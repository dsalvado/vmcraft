//! A VNC client without I/O: the Remote Framebuffer protocol, version 3.8, written from
//! RFC 6143.
//!
//! [`Client::feed`] takes whatever bytes came from the server, in pieces of any size;
//! [`Client::take_output`] gives the bytes to send back, and [`Client::take_events`]
//! what happened (the screen ready, a part of it changed, a new pointer shape). The
//! client keeps the screen itself, as RGBA ([`Client::framebuffer`]), so a front end
//! only copies the parts that changed.
//!
//! It asks for 32-bit true colour and the encodings Raw, CopyRect, Hextile and ZRLE. Raw
//! comes first: over a socket on the same computer, compressing a frame and undoing it
//! costs far more than moving it. The pseudo-encodings are the pointer shape
//! (`Cursor`), `DesktopSize` and its extended form, with which the client can ask for a
//! screen size ([`Client::request_size`]), and QEMU's extended key events, which carry keys by their place on the keyboard (QEMU key
//! numbers, as the D-Bus console uses). Only the "None" security type is offered: the
//! client is meant for QEMU's VNC on a private Unix socket, never the network.
//!
//! Everything from the server is hostile. Every size is checked before anything is
//! allocated ([`MAX_SIDE`], [`MAX_PIXELS`], [`MAX_ZRLE`]); a message that breaks the
//! protocol ends the session with [`RfbError`], never a panic. Large updates are taken
//! a row or a tile at a time, so a slow server never makes the client parse the same
//! bytes twice.

use flate2::{Decompress, FlushDecompress, Status};

/// The longest side of a screen the client takes.
pub const MAX_SIDE: u32 = 16_384;
/// The most pixels a screen may have (128 MiB of RGBA).
pub const MAX_PIXELS: u64 = 1 << 25;
/// The longest side of a pointer shape.
pub const MAX_CURSOR_SIDE: u32 = 512;
/// The most compressed bytes one ZRLE rectangle may have.
pub const MAX_ZRLE: u32 = 64 << 20;
/// The most decompressed bytes one ZRLE rectangle may have.
const MAX_ZRLE_OUTPUT: usize = 160 << 20;
/// The longest desktop name or refusal reason taken; longer ones end the session.
const MAX_TEXT: u32 = 64 << 10;
/// The most clipboard text kept from the server; the rest is skipped.
pub const MAX_CUT_TEXT: usize = 1 << 20;

/// Encodings, as RFC 6143 numbers them (and QEMU's extended key event).
const RAW: i32 = 0;
const COPY_RECT: i32 = 1;
const HEXTILE: i32 = 5;
const ZRLE: i32 = 16;
const CURSOR: i32 = -239;
const DESKTOP_SIZE: i32 = -223;
const EXTENDED_DESKTOP_SIZE: i32 = -308;
const QEMU_EXTENDED_KEY: i32 = -258;

/// What the client asks for, best first.
const ENCODINGS: [i32; 8] = [
    RAW,
    ZRLE,
    HEXTILE,
    COPY_RECT,
    CURSOR,
    EXTENDED_DESKTOP_SIZE,
    DESKTOP_SIZE,
    QEMU_EXTENDED_KEY,
];

/// Why the session ended.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RfbError {
    #[error("the server isn't a VNC server: {0}")]
    NotVnc(String),
    #[error("the server refused the connection: {0}")]
    Refused(String),
    #[error("the server wants a password or encryption, which this client doesn't offer")]
    Security,
    #[error("the server broke the protocol: {0}")]
    Protocol(String),
}

fn protocol(why: impl Into<String>) -> RfbError {
    RfbError::Protocol(why.into())
}

/// A rectangle of the screen, in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// The server's pointer shape, as straight-alpha RGBA.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cursor {
    pub width: u32,
    pub height: u32,
    pub hot_x: u32,
    pub hot_y: u32,
    pub rgba: Vec<u8>,
}

/// What the server did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// The handshake is done: the screen's size and the desktop's name.
    Ready {
        width: u32,
        height: u32,
        name: String,
    },
    /// The screen has a new size (and is black until drawn).
    Resized {
        width: u32,
        height: u32,
    },
    /// This part of the screen changed.
    Damage(Rect),
    /// A new pointer shape; an empty one hides the pointer.
    Cursor(Cursor),
    Bell,
    /// The server's clipboard (Latin-1, at most [`MAX_CUT_TEXT`] bytes kept).
    CutText(String),
    /// The server takes keys by their place on the keyboard.
    ExtendedKeys,
    /// The server takes requests for a screen size ([`Client::request_size`]).
    Resizable,
    /// The server can't give the size asked for (its code, never 0): the display
    /// device doesn't change its size, say.
    SizeRefused(u32),
}

/// Where the handshake stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Version,
    Security,
    SecurityResult,
    ServerInit,
    Normal,
}

/// A rectangle partly read.
#[derive(Debug, Clone, Copy)]
enum InRect {
    /// Raw pixels, `row` rows done.
    Raw { rect: Rect, row: u32 },
    /// Hextile, `tile` tiles done, with the colours carried from tile to tile.
    Hextile {
        rect: Rect,
        tile: u32,
        bg: [u8; 4],
        fg: [u8; 4],
    },
}

/// A VNC session's state.
pub struct Client {
    stage: Stage,
    /// The protocol's minor version: 3, 7 or 8.
    minor: u8,
    /// Bytes from the server not yet taken.
    input: Vec<u8>,
    output: Vec<u8>,
    events: Vec<Event>,
    width: u32,
    height: u32,
    /// The screen, RGBA.
    fb: Vec<u8>,
    /// Rectangles left in the update being read, while one is.
    rects_left: Option<u16>,
    rect: Option<InRect>,
    /// Clipboard text left to read, and what is kept of it.
    cut_left: u32,
    cut_text: Vec<u8>,
    in_cut_text: bool,
    zlib: Decompress,
    extended_keys: bool,
    resizable: bool,
    failed: Option<RfbError>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("stage", &self.stage)
            .field("width", &self.width)
            .field("height", &self.height)
            .finish_non_exhaustive()
    }
}

impl Default for Client {
    fn default() -> Self {
        Self::new()
    }
}

/// Reads big-endian numbers and byte runs off a slice; `None` when the slice ends first.
struct Reader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, at: 0 }
    }

    fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.at.checked_add(n)?;
        let bytes = self.data.get(self.at..end)?;
        self.at = end;
        Some(bytes)
    }

    fn u8(&mut self) -> Option<u8> {
        self.bytes(1)?.first().copied()
    }

    fn u16(&mut self) -> Option<u16> {
        let b = self.bytes(2)?;
        Some(u16::from_be_bytes([*b.first()?, *b.get(1)?]))
    }

    fn u32(&mut self) -> Option<u32> {
        let b = self.bytes(4)?;
        Some(u32::from_be_bytes([
            *b.first()?,
            *b.get(1)?,
            *b.get(2)?,
            *b.get(3)?,
        ]))
    }

    fn i32(&mut self) -> Option<i32> {
        self.u32().map(|n| i32::from_be_bytes(n.to_be_bytes()))
    }

    /// A 32-bit pixel in the format the client asked for (little-endian, red at bit
    /// 16): blue, green, red, unused.
    fn pixel(&mut self) -> Option<[u8; 4]> {
        let b = self.bytes(4)?;
        Some([*b.get(2)?, *b.get(1)?, *b.first()?, 255])
    }

    /// ZRLE's compressed pixel: the three bytes that carry colour.
    fn cpixel(&mut self) -> Option<[u8; 4]> {
        let b = self.bytes(3)?;
        Some([*b.get(2)?, *b.get(1)?, *b.first()?, 255])
    }

    fn done(&self) -> bool {
        self.at >= self.data.len()
    }
}

/// Bytes of a `width` × `height` RGBA image, if it may be had.
fn image_bytes(width: u32, height: u32) -> Option<usize> {
    let pixels = u64::from(width).checked_mul(u64::from(height))?;
    (width <= MAX_SIDE && height <= MAX_SIDE && pixels <= MAX_PIXELS)
        .then(|| usize::try_from(pixels * 4).ok())
        .flatten()
}

impl Client {
    pub fn new() -> Self {
        Self {
            stage: Stage::Version,
            minor: 8,
            input: Vec::new(),
            output: Vec::new(),
            events: Vec::new(),
            width: 0,
            height: 0,
            fb: Vec::new(),
            rects_left: None,
            rect: None,
            cut_left: 0,
            cut_text: Vec::new(),
            in_cut_text: false,
            zlib: Decompress::new(true),
            extended_keys: false,
            resizable: false,
            failed: None,
        }
    }

    /// Takes bytes from the server. Once it returns an error the session is over, and
    /// every later call returns the same error.
    pub fn feed(&mut self, data: &[u8]) -> Result<(), RfbError> {
        if let Some(error) = &self.failed {
            return Err(error.clone());
        }
        self.input.extend_from_slice(data);
        let input = std::mem::take(&mut self.input);
        let mut at = 0;
        let result = loop {
            let rest = input.get(at..).unwrap_or_default();
            if rest.is_empty() && self.rects_left.is_none() {
                break Ok(());
            }
            match self.step(rest) {
                Ok(Some(used)) => at = at.saturating_add(used),
                Ok(None) => break Ok(()),
                Err(error) => break Err(error),
            }
        };
        self.input = input.get(at..).unwrap_or_default().to_vec();
        if let Err(error) = &result {
            self.failed = Some(error.clone());
            self.input.clear();
        }
        result
    }

    /// The bytes to send to the server.
    pub fn take_output(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.output)
    }

    /// What happened since the last call.
    pub fn take_events(&mut self) -> Vec<Event> {
        std::mem::take(&mut self.events)
    }

    /// The screen's size.
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// The screen, RGBA, row after row.
    pub fn framebuffer(&self) -> &[u8] {
        &self.fb
    }

    /// Whether the handshake is done.
    pub fn ready(&self) -> bool {
        self.stage == Stage::Normal && self.failed.is_none()
    }

    /// Whether keys can go by their place on the keyboard (QEMU's extended key events).
    pub fn extended_keys(&self) -> bool {
        self.extended_keys
    }

    /// Presses or releases the key with QEMU key number `qnum` (XT scan codes, extended
    /// ones as `0x80 | code`). Sent only once the server took extended key events;
    /// `false` when it wasn't sent.
    pub fn key(&mut self, qnum: u32, down: bool) -> bool {
        if !self.ready() || !self.extended_keys || qnum == 0 || qnum > 0xff {
            return false;
        }
        self.output.extend_from_slice(&[255, 0]);
        self.output
            .extend_from_slice(&u16::from(down).to_be_bytes());
        self.output.extend_from_slice(&0_u32.to_be_bytes());
        self.output.extend_from_slice(&qnum.to_be_bytes());
        true
    }

    /// Asks the server for a screen of `width` × `height`, as one display. QEMU passes it
    /// to the guest, which may follow. Sent only once the server said it takes such
    /// requests ([`Event::Resizable`]); `false` when it wasn't sent.
    pub fn request_size(&mut self, width: u32, height: u32) -> bool {
        let sides = (u16::try_from(width), u16::try_from(height));
        let (Ok(w), Ok(h)) = sides else {
            return false;
        };
        if !self.ready() || !self.resizable || image_bytes(width, height).is_none_or(|n| n == 0) {
            return false;
        }
        let (w, h) = (w.to_be_bytes(), h.to_be_bytes());
        self.output.extend_from_slice(&[251, 0]);
        self.output.extend_from_slice(&w);
        self.output.extend_from_slice(&h);
        // One screen, id 0, at the top left, no flags.
        self.output.extend_from_slice(&[1, 0]);
        self.output.extend_from_slice(&[0; 8]);
        self.output.extend_from_slice(&w);
        self.output.extend_from_slice(&h);
        self.output.extend_from_slice(&[0; 4]);
        true
    }

    /// Moves the pointer to (`x`, `y`) on the screen (clamped to it), with the buttons
    /// in `buttons` held: bit 0 left, 1 middle, 2 right, 3 and 4 the wheel's up and
    /// down, 5 and 6 its left and right (QEMU's reading).
    pub fn pointer(&mut self, buttons: u8, x: u32, y: u32) -> bool {
        if !self.ready() {
            return false;
        }
        let clamp =
            |n: u32, side: u32| u16::try_from(n.min(side.saturating_sub(1))).unwrap_or(u16::MAX);
        self.output.push(5);
        self.output.push(buttons);
        self.output
            .extend_from_slice(&clamp(x, self.width).to_be_bytes());
        self.output
            .extend_from_slice(&clamp(y, self.height).to_be_bytes());
        true
    }

    /// One step: how many bytes of `data` it took, or `None` until more come.
    fn step(&mut self, data: &[u8]) -> Result<Option<usize>, RfbError> {
        match self.stage {
            Stage::Version => self.version(data),
            Stage::Security => self.security(data),
            Stage::SecurityResult => self.security_result(data),
            Stage::ServerInit => self.server_init(data),
            Stage::Normal => self.normal(data),
        }
    }

    fn version(&mut self, data: &[u8]) -> Result<Option<usize>, RfbError> {
        let Some(line) = data.get(..12) else {
            return Ok(None);
        };
        let text = String::from_utf8_lossy(line);
        let minor = text
            .strip_prefix("RFB 003.")
            .and_then(|rest| rest.strip_suffix('\n'))
            .and_then(|minor| minor.parse::<u16>().ok())
            .ok_or_else(|| RfbError::NotVnc(text.escape_debug().to_string()))?;
        // 3.3 and 3.7 as they are; anything newer speaks 3.8 (RFC 6143 §7.1.1).
        self.minor = match minor {
            3..=6 => 3,
            7 => 7,
            _ => 8,
        };
        self.output
            .extend_from_slice(format!("RFB 003.00{}\n", self.minor).as_bytes());
        self.stage = Stage::Security;
        Ok(Some(12))
    }

    /// A refusal's reason: a length and the text.
    fn reason(r: &mut Reader<'_>) -> Result<Option<String>, RfbError> {
        let Some(length) = r.u32() else {
            return Ok(None);
        };
        if length > MAX_TEXT {
            return Err(RfbError::Refused("(a reason too long to read)".into()));
        }
        let Some(text) = r.bytes(length as usize) else {
            return Ok(None);
        };
        Ok(Some(String::from_utf8_lossy(text).into_owned()))
    }

    fn security(&mut self, data: &[u8]) -> Result<Option<usize>, RfbError> {
        let mut r = Reader::new(data);
        if self.minor == 3 {
            // RFB 3.3: the server picks: 0 refused, 1 none, 2 a password.
            let Some(kind) = r.u32() else {
                return Ok(None);
            };
            return match kind {
                0 => match Self::reason(&mut r)? {
                    Some(why) => Err(RfbError::Refused(why)),
                    None => Ok(None),
                },
                1 => {
                    self.client_init();
                    Ok(Some(r.at))
                }
                _ => Err(RfbError::Security),
            };
        }
        let Some(count) = r.u8() else {
            return Ok(None);
        };
        if count == 0 {
            return match Self::reason(&mut r)? {
                Some(why) => Err(RfbError::Refused(why)),
                None => Ok(None),
            };
        }
        let Some(kinds) = r.bytes(usize::from(count)) else {
            return Ok(None);
        };
        if !kinds.contains(&1) {
            return Err(RfbError::Security);
        }
        self.output.push(1);
        if self.minor == 8 {
            self.stage = Stage::SecurityResult;
        } else {
            self.client_init();
        }
        Ok(Some(r.at))
    }

    fn security_result(&mut self, data: &[u8]) -> Result<Option<usize>, RfbError> {
        let mut r = Reader::new(data);
        let Some(result) = r.u32() else {
            return Ok(None);
        };
        if result == 0 {
            self.client_init();
            return Ok(Some(r.at));
        }
        match Self::reason(&mut r)? {
            Some(why) => Err(RfbError::Refused(why)),
            None => Ok(None),
        }
    }

    /// Asks to share the desktop with other clients.
    fn client_init(&mut self) {
        self.output.push(1);
        self.stage = Stage::ServerInit;
    }

    fn server_init(&mut self, data: &[u8]) -> Result<Option<usize>, RfbError> {
        let mut r = Reader::new(data);
        let (Some(width), Some(height), Some(_format), Some(length)) =
            (r.u16(), r.u16(), r.bytes(16), r.u32())
        else {
            return Ok(None);
        };
        if length > MAX_TEXT {
            return Err(protocol(format!("a desktop name of {length} bytes")));
        }
        let Some(name) = r.bytes(length as usize) else {
            return Ok(None);
        };
        let name: String = String::from_utf8_lossy(name).chars().take(256).collect();
        self.resize(u32::from(width), u32::from(height))?;
        self.stage = Stage::Normal;
        // 32-bit true colour, little-endian, red at bit 16: bytes blue, green, red.
        self.output
            .extend_from_slice(&[0, 0, 0, 0, 32, 24, 0, 1, 0, 255, 0, 255, 0, 255, 16, 8, 0]);
        self.output.extend_from_slice(&[0, 0, 0]);
        self.output.extend_from_slice(&[2, 0]);
        let count = u16::try_from(ENCODINGS.len()).unwrap_or(0);
        self.output.extend_from_slice(&count.to_be_bytes());
        for encoding in ENCODINGS {
            self.output.extend_from_slice(&encoding.to_be_bytes());
        }
        self.request(false);
        self.events.push(Event::Ready {
            width: self.width,
            height: self.height,
            name,
        });
        Ok(Some(r.at))
    }

    /// Asks for the whole screen: what changed when `incremental`, else all of it.
    fn request(&mut self, incremental: bool) {
        let side = |n: u32| u16::try_from(n).unwrap_or(u16::MAX);
        self.output.push(3);
        self.output.push(u8::from(incremental));
        self.output.extend_from_slice(&[0, 0, 0, 0]);
        self.output
            .extend_from_slice(&side(self.width).to_be_bytes());
        self.output
            .extend_from_slice(&side(self.height).to_be_bytes());
    }

    /// A new, black screen of `width` × `height`.
    fn resize(&mut self, width: u32, height: u32) -> Result<(), RfbError> {
        let bytes = image_bytes(width, height)
            .ok_or_else(|| protocol(format!("a {width} × {height} screen")))?;
        self.width = width;
        self.height = height;
        self.fb = vec![0; bytes];
        for alpha in self.fb.iter_mut().skip(3).step_by(4) {
            *alpha = 255;
        }
        Ok(())
    }

    fn normal(&mut self, data: &[u8]) -> Result<Option<usize>, RfbError> {
        if self.in_cut_text {
            return Ok(self.cut_text_part(data));
        }
        if let Some(left) = self.rects_left {
            return self.update_part(data, left);
        }
        let mut r = Reader::new(data);
        let Some(kind) = r.u8() else {
            return Ok(None);
        };
        match kind {
            0 => {
                let (Some(_), Some(count)) = (r.u8(), r.u16()) else {
                    return Ok(None);
                };
                self.rects_left = Some(count);
                Ok(Some(r.at))
            }
            // Colour map entries: only for colour-mapped formats, which the client
            // never asks for; read past them.
            1 => {
                let (Some(_), Some(_first), Some(count)) = (r.u8(), r.u16(), r.u16()) else {
                    return Ok(None);
                };
                match r.bytes(usize::from(count) * 6) {
                    Some(_) => Ok(Some(r.at)),
                    None => Ok(None),
                }
            }
            2 => {
                self.events.push(Event::Bell);
                Ok(Some(r.at))
            }
            3 => {
                let (Some(_), Some(length)) = (r.bytes(3), r.u32()) else {
                    return Ok(None);
                };
                self.cut_left = length;
                self.cut_text.clear();
                if length == 0 {
                    self.finish_cut_text();
                } else {
                    self.in_cut_text = true;
                }
                Ok(Some(r.at))
            }
            other => Err(protocol(format!("message type {other}"))),
        }
    }

    /// Reads the server's clipboard text, keeping at most [`MAX_CUT_TEXT`] bytes.
    fn cut_text_part(&mut self, data: &[u8]) -> Option<usize> {
        if self.cut_left == 0 {
            self.finish_cut_text();
            return Some(0);
        }
        if data.is_empty() {
            return None;
        }
        let take = data.len().min(self.cut_left as usize);
        let piece = data.get(..take).unwrap_or_default();
        let room = MAX_CUT_TEXT.saturating_sub(self.cut_text.len());
        self.cut_text
            .extend_from_slice(piece.get(..room.min(piece.len())).unwrap_or_default());
        self.cut_left = self.cut_left.saturating_sub(take as u32);
        if self.cut_left == 0 {
            self.finish_cut_text();
        }
        Some(take)
    }

    fn finish_cut_text(&mut self) {
        self.in_cut_text = false;
        // Latin-1: each byte is the character with its number.
        let text = self.cut_text.iter().map(|b| char::from(*b)).collect();
        self.events.push(Event::CutText(text));
        self.cut_text.clear();
    }

    /// One piece of a framebuffer update: a rectangle's header, a row or tile of one,
    /// or a whole small rectangle.
    fn update_part(&mut self, data: &[u8], left: u16) -> Result<Option<usize>, RfbError> {
        if let Some(rect) = self.rect {
            return self.rect_part(data, rect);
        }
        if left == 0 {
            self.rects_left = None;
            self.request(true);
            return Ok(Some(0));
        }
        let mut r = Reader::new(data);
        let (Some(x), Some(y), Some(width), Some(height), Some(encoding)) =
            (r.u16(), r.u16(), r.u16(), r.u16(), r.i32())
        else {
            return Ok(None);
        };
        let rect = Rect {
            x: u32::from(x),
            y: u32::from(y),
            width: u32::from(width),
            height: u32::from(height),
        };
        let header = r.at;
        let used = match encoding {
            RAW => {
                self.inside(rect)?;
                self.rect = Some(InRect::Raw { rect, row: 0 });
                Some(header)
            }
            HEXTILE => {
                self.inside(rect)?;
                self.rect = Some(InRect::Hextile {
                    rect,
                    tile: 0,
                    bg: [0, 0, 0, 255],
                    fg: [255, 255, 255, 255],
                });
                Some(header)
            }
            COPY_RECT => {
                let (Some(sx), Some(sy)) = (r.u16(), r.u16()) else {
                    return Ok(None);
                };
                self.copy_rect(rect, u32::from(sx), u32::from(sy))?;
                self.done_rect(left);
                Some(r.at)
            }
            ZRLE => {
                let Some(length) = r.u32() else {
                    return Ok(None);
                };
                if length > MAX_ZRLE {
                    return Err(protocol(format!("{length} bytes of ZRLE")));
                }
                let Some(compressed) = r.bytes(length as usize) else {
                    return Ok(None);
                };
                self.inside(rect)?;
                self.zrle(rect, compressed)?;
                self.done_rect(left);
                Some(r.at)
            }
            CURSOR => {
                if rect.width > MAX_CURSOR_SIDE || rect.height > MAX_CURSOR_SIDE {
                    return Err(protocol(format!(
                        "a {} × {} pointer",
                        rect.width, rect.height
                    )));
                }
                let pixels = (rect.width * rect.height) as usize;
                let mask_row = rect.width.div_ceil(8) as usize;
                let (Some(colours), Some(mask)) = (
                    r.bytes(pixels * 4),
                    r.bytes(mask_row * rect.height as usize),
                ) else {
                    return Ok(None);
                };
                self.cursor(rect, colours, mask, mask_row);
                self.done_rect(left);
                Some(r.at)
            }
            DESKTOP_SIZE => {
                self.resize(rect.width, rect.height)?;
                self.events.push(Event::Resized {
                    width: self.width,
                    height: self.height,
                });
                self.done_rect(left);
                Some(header)
            }
            EXTENDED_DESKTOP_SIZE => {
                let (Some(screens), Some(_)) = (r.u8(), r.bytes(3)) else {
                    return Ok(None);
                };
                if r.bytes(usize::from(screens) * 16).is_none() {
                    return Ok(None);
                }
                if !self.resizable {
                    self.resizable = true;
                    self.events.push(Event::Resizable);
                }
                // `x` says who asked (1: this client) and `y` the answer: 0 done, 4 the
                // request passed on (QEMU's), anything else a refusal.
                if rect.x == 1 && rect.y != 0 {
                    if rect.y != 4 {
                        self.events.push(Event::SizeRefused(rect.y));
                    }
                } else if (rect.width, rect.height) != (self.width, self.height) {
                    self.resize(rect.width, rect.height)?;
                    self.events.push(Event::Resized {
                        width: self.width,
                        height: self.height,
                    });
                }
                self.done_rect(left);
                Some(r.at)
            }
            QEMU_EXTENDED_KEY => {
                if !self.extended_keys {
                    self.extended_keys = true;
                    self.events.push(Event::ExtendedKeys);
                }
                self.done_rect(left);
                Some(header)
            }
            other => return Err(protocol(format!("encoding {other}, never asked for"))),
        };
        Ok(used)
    }

    /// One rectangle less in the update; asks for the next once none are left.
    fn done_rect(&mut self, left: u16) {
        let left = left.saturating_sub(1);
        self.rect = None;
        if left == 0 {
            self.rects_left = None;
            self.request(true);
        } else {
            self.rects_left = Some(left);
        }
    }

    /// Refuses a rectangle that isn't wholly on the screen.
    fn inside(&self, rect: Rect) -> Result<(), RfbError> {
        let fits =
            |at: u32, side: u32, limit: u32| at.checked_add(side).is_some_and(|end| end <= limit);
        if fits(rect.x, rect.width, self.width) && fits(rect.y, rect.height, self.height) {
            Ok(())
        } else {
            Err(protocol(format!(
                "a {} × {} rectangle at {}, {} on a {} × {} screen",
                rect.width, rect.height, rect.x, rect.y, self.width, self.height
            )))
        }
    }

    /// The byte offset of pixel (`x`, `y`) in the screen.
    fn offset(&self, x: u32, y: u32) -> usize {
        (y as usize * self.width as usize + x as usize) * 4
    }

    /// Writes `row` (RGBA) at (`x`, `y`); the caller checked it fits.
    fn put_row(&mut self, x: u32, y: u32, row: &[u8]) {
        let at = self.offset(x, y);
        if let Some(target) = self.fb.get_mut(at..at + row.len()) {
            target.copy_from_slice(row);
        }
    }

    /// Fills `rect` with `colour`; the caller checked it fits.
    fn fill(&mut self, rect: Rect, colour: [u8; 4]) {
        let row: Vec<u8> = colour.repeat(rect.width as usize);
        for y in rect.y..rect.y + rect.height {
            self.put_row(rect.x, y, &row);
        }
    }

    fn damage(&mut self, rect: Rect) {
        if rect.width > 0 && rect.height > 0 {
            self.events.push(Event::Damage(rect));
        }
    }

    fn rect_part(&mut self, data: &[u8], in_rect: InRect) -> Result<Option<usize>, RfbError> {
        let left = self.rects_left.unwrap_or(0);
        match in_rect {
            InRect::Raw { rect, row } => {
                if row >= rect.height || rect.width == 0 {
                    self.damage(rect);
                    self.done_rect(left);
                    return Ok(Some(0));
                }
                // As many whole rows as have come, straight into the screen.
                let row_bytes = rect.width as usize * 4;
                let rows = (data.len() / row_bytes).min((rect.height - row) as usize);
                if rows == 0 {
                    return Ok(None);
                }
                for (y, line) in (rect.y + row..).zip(data.chunks_exact(row_bytes).take(rows)) {
                    let at = self.offset(rect.x, y);
                    if let Some(target) = self.fb.get_mut(at..at + row_bytes) {
                        for (to, from) in target
                            .as_chunks_mut::<4>()
                            .0
                            .iter_mut()
                            .zip(line.as_chunks::<4>().0)
                        {
                            *to = rgba(from);
                        }
                    }
                }
                self.rect = Some(InRect::Raw {
                    rect,
                    row: row + rows as u32,
                });
                Ok(Some(rows * row_bytes))
            }
            InRect::Hextile { rect, tile, bg, fg } => {
                let across = rect.width.div_ceil(16);
                let tiles = across * rect.height.div_ceil(16);
                if tile >= tiles {
                    self.damage(rect);
                    self.done_rect(left);
                    return Ok(Some(0));
                }
                let tx = rect.x + (tile % across) * 16;
                let ty = rect.y + (tile / across) * 16;
                let area = Rect {
                    x: tx,
                    y: ty,
                    width: (rect.x + rect.width - tx).min(16),
                    height: (rect.y + rect.height - ty).min(16),
                };
                let Some((used, bg, fg)) = self.hextile_tile(data, area, bg, fg)? else {
                    return Ok(None);
                };
                self.rect = Some(InRect::Hextile {
                    rect,
                    tile: tile + 1,
                    bg,
                    fg,
                });
                Ok(Some(used))
            }
        }
    }

    /// One Hextile tile at `area`: the bytes it took and the colours it leaves, or
    /// `None` until the whole tile has come.
    #[allow(clippy::type_complexity)]
    fn hextile_tile(
        &mut self,
        data: &[u8],
        area: Rect,
        mut bg: [u8; 4],
        mut fg: [u8; 4],
    ) -> Result<Option<(usize, [u8; 4], [u8; 4])>, RfbError> {
        let mut r = Reader::new(data);
        let Some(flags) = r.u8() else {
            return Ok(None);
        };
        if flags & 1 != 0 {
            let Some(bytes) = r.bytes((area.width * area.height) as usize * 4) else {
                return Ok(None);
            };
            for (row, line) in bytes.chunks_exact(area.width as usize * 4).enumerate() {
                let pixels: Vec<u8> = line.as_chunks::<4>().0.iter().flat_map(rgba).collect();
                self.put_row(area.x, area.y + row as u32, &pixels);
            }
            return Ok(Some((r.at, bg, fg)));
        }
        if flags & 2 != 0 {
            let Some(colour) = r.pixel() else {
                return Ok(None);
            };
            bg = colour;
        }
        if flags & 4 != 0 {
            let Some(colour) = r.pixel() else {
                return Ok(None);
            };
            fg = colour;
        }
        let mut subrects = Vec::new();
        if flags & 8 != 0 {
            let Some(count) = r.u8() else {
                return Ok(None);
            };
            let coloured = flags & 16 != 0;
            for _ in 0..count {
                let colour = if coloured {
                    let Some(colour) = r.pixel() else {
                        return Ok(None);
                    };
                    colour
                } else {
                    fg
                };
                let (Some(xy), Some(wh)) = (r.u8(), r.u8()) else {
                    return Ok(None);
                };
                let sx = u32::from(xy >> 4);
                let sy = u32::from(xy & 15);
                let sw = u32::from(wh >> 4) + 1;
                let sh = u32::from(wh & 15) + 1;
                if sx + sw > area.width || sy + sh > area.height {
                    return Err(protocol("a Hextile subrectangle past its tile"));
                }
                subrects.push((
                    Rect {
                        x: area.x + sx,
                        y: area.y + sy,
                        width: sw,
                        height: sh,
                    },
                    colour,
                ));
            }
        }
        self.fill(area, bg);
        for (rect, colour) in subrects {
            self.fill(rect, colour);
        }
        Ok(Some((r.at, bg, fg)))
    }

    fn copy_rect(&mut self, rect: Rect, sx: u32, sy: u32) -> Result<(), RfbError> {
        self.inside(rect)?;
        self.inside(Rect {
            x: sx,
            y: sy,
            ..rect
        })?;
        let row_bytes = rect.width as usize * 4;
        let mut copy = Vec::with_capacity(row_bytes * rect.height as usize);
        for row in 0..rect.height {
            let at = self.offset(sx, sy + row);
            copy.extend_from_slice(self.fb.get(at..at + row_bytes).unwrap_or_default());
        }
        for (row, line) in copy.chunks_exact(row_bytes.max(1)).enumerate() {
            self.put_row(rect.x, rect.y + row as u32, line);
        }
        self.damage(rect);
        Ok(())
    }

    fn cursor(&mut self, rect: Rect, colours: &[u8], mask: &[u8], mask_row: usize) {
        let mut rgba = Vec::with_capacity(colours.len());
        for (index, pixel) in colours.as_chunks::<4>().0.iter().enumerate() {
            let x = index % rect.width.max(1) as usize;
            let y = index / rect.width.max(1) as usize;
            let bits = mask.get(y * mask_row + x / 8).copied().unwrap_or(0);
            let shown = bits & (0x80 >> (x % 8)) != 0;
            let [r, g, b, _] = self::rgba(pixel);
            rgba.extend_from_slice(&[r, g, b, if shown { 255 } else { 0 }]);
        }
        self.events.push(Event::Cursor(Cursor {
            width: rect.width,
            height: rect.height,
            hot_x: rect.x.min(rect.width.saturating_sub(1)),
            hot_y: rect.y.min(rect.height.saturating_sub(1)),
            rgba,
        }));
    }

    /// Inflates `compressed` with the session's zlib stream, at most `limit` bytes.
    fn inflate(&mut self, compressed: &[u8], limit: usize) -> Result<Vec<u8>, RfbError> {
        let mut out: Vec<u8> = Vec::new();
        let start_in = self.zlib.total_in();
        loop {
            let taken = usize::try_from(self.zlib.total_in() - start_in).unwrap_or(usize::MAX);
            let rest = compressed.get(taken..).unwrap_or_default();
            if out.len() == out.capacity() {
                if out.len() >= limit {
                    return Err(protocol("ZRLE that inflates past its rectangle"));
                }
                out.reserve((64 << 10).min(limit - out.len()).max(1));
            }
            let before = (self.zlib.total_in(), self.zlib.total_out());
            let status = self
                .zlib
                .decompress_vec(rest, &mut out, FlushDecompress::Sync)
                .map_err(|e| protocol(format!("ZRLE's zlib data: {e}")))?;
            let progressed = (self.zlib.total_in(), self.zlib.total_out()) != before;
            let all_in = self.zlib.total_in() - start_in >= compressed.len() as u64;
            if status == Status::StreamEnd {
                return Err(protocol("ZRLE's zlib stream ended"));
            }
            if all_in && out.len() < out.capacity() {
                return Ok(out);
            }
            if !progressed && out.len() < out.capacity() {
                return Ok(out);
            }
        }
    }

    fn zrle(&mut self, rect: Rect, compressed: &[u8]) -> Result<(), RfbError> {
        let tiles = rect.width.div_ceil(64) as usize * rect.height.div_ceil(64) as usize;
        // The most a tile can take: a palette of 127 and a run byte per pixel at most
        // four bytes each.
        let limit = tiles
            .saturating_mul(1 + 127 * 3 + 64 * 64 * 4 + 64 * 64 * 4)
            .min(MAX_ZRLE_OUTPUT);
        let data = self.inflate(compressed, limit)?;
        let mut r = Reader::new(&data);
        let mut ty = rect.y;
        while ty < rect.y + rect.height {
            let th = (rect.y + rect.height - ty).min(64);
            let mut tx = rect.x;
            while tx < rect.x + rect.width {
                let tw = (rect.x + rect.width - tx).min(64);
                let pixels = zrle_tile(&mut r, tw, th)?;
                for (row, line) in pixels.chunks_exact(tw as usize * 4).enumerate() {
                    self.put_row(tx, ty + row as u32, line);
                }
                tx += 64;
            }
            ty += 64;
        }
        if !r.done() {
            return Err(protocol("ZRLE data left over after its tiles"));
        }
        self.damage(rect);
        Ok(())
    }
}

/// A 32-bit pixel in the format the client asked for (blue, green, red, unused) as RGBA.
fn rgba(pixel: &[u8; 4]) -> [u8; 4] {
    let [b, g, r, _] = *pixel;
    [r, g, b, 255]
}

/// A ZRLE run length: bytes of 255 add up, and the first other byte ends it.
fn run_length(r: &mut Reader<'_>) -> Result<usize, RfbError> {
    let mut length: usize = 1;
    loop {
        let byte = r.u8().ok_or_else(|| protocol("a ZRLE run cut short"))?;
        length = length.saturating_add(usize::from(byte));
        if byte != 255 {
            return Ok(length);
        }
    }
}

/// One ZRLE tile of `tw` × `th`, as RGBA.
fn zrle_tile(r: &mut Reader<'_>, tw: u32, th: u32) -> Result<Vec<u8>, RfbError> {
    let short = || protocol("a ZRLE tile cut short");
    let count = (tw * th) as usize;
    let mut out: Vec<u8> = Vec::with_capacity(count * 4);
    let kind = r.u8().ok_or_else(short)?;
    match kind {
        0 => {
            for _ in 0..count {
                out.extend_from_slice(&r.cpixel().ok_or_else(short)?);
            }
        }
        1 => {
            let colour = r.cpixel().ok_or_else(short)?;
            out = colour.repeat(count);
        }
        2..=16 => {
            let palette: Vec<[u8; 4]> = (0..kind)
                .map(|_| r.cpixel().ok_or_else(short))
                .collect::<Result<_, _>>()?;
            let bits: u32 = match kind {
                2 => 1,
                3..=4 => 2,
                _ => 4,
            };
            let row_bytes = (tw * bits).div_ceil(8) as usize;
            for _ in 0..th {
                let row = r.bytes(row_bytes).ok_or_else(short)?;
                for x in 0..tw {
                    let bit = x * bits;
                    let byte = row.get((bit / 8) as usize).copied().unwrap_or(0);
                    let shift = 8 - bits - bit % 8;
                    let index = (byte >> shift) & ((1 << bits) - 1) as u8;
                    let colour = palette
                        .get(usize::from(index))
                        .ok_or_else(|| protocol("a ZRLE palette index past its palette"))?;
                    out.extend_from_slice(colour);
                }
            }
        }
        128 => {
            while out.len() < count * 4 {
                let colour = r.cpixel().ok_or_else(short)?;
                let length = run_length(r)?;
                if out.len() / 4 + length > count {
                    return Err(protocol("a ZRLE run past its tile"));
                }
                out.extend_from_slice(&colour.repeat(length));
            }
        }
        130..=255 => {
            let size = usize::from(kind - 128);
            let palette: Vec<[u8; 4]> = (0..size)
                .map(|_| r.cpixel().ok_or_else(short))
                .collect::<Result<_, _>>()?;
            while out.len() < count * 4 {
                let index = r.u8().ok_or_else(short)?;
                let colour = palette
                    .get(usize::from(index & 127))
                    .ok_or_else(|| protocol("a ZRLE palette index past its palette"))?;
                let length = if index & 128 != 0 { run_length(r)? } else { 1 };
                if out.len() / 4 + length > count {
                    return Err(protocol("a ZRLE run past its tile"));
                }
                out.extend_from_slice(&colour.repeat(length));
            }
        }
        other => return Err(protocol(format!("ZRLE tile type {other}"))),
    }
    Ok(out)
}

#[cfg(test)]
mod tests;
