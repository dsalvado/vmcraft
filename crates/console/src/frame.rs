//! The console's picture: QEMU's 2D scanouts and updates, checked and turned into RGBA.
//!
//! QEMU sends a whole surface (`Scanout`) when the guest's display mode changes, then
//! rectangles of it (`Update`). Pixels come in a pixman format, named by a code that
//! packs bits per pixel, channel order and each channel's width. Everything here is
//! from another process and treated as hostile: sizes are capped, strides and data
//! lengths checked, rectangles must lie inside the surface, and unknown formats are
//! refused, never guessed. Nothing panics or indexes out of bounds whatever arrives.

/// The widest or tallest surface accepted.
pub const MAX_SIDE: u32 = 16_384;
/// The most pixels in a surface: 8K UHD (7680 × 4320) fits.
pub const MAX_PIXELS: u64 = 1 << 25;
/// The widest or tallest pointer shape accepted.
pub const MAX_CURSOR_SIDE: u32 = 512;

/// A rectangle of the surface, in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    /// The smallest rectangle holding both.
    pub fn union(self, other: Rect) -> Rect {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let right = (self.x + self.width).max(other.x + other.width);
        let bottom = (self.y + self.height).max(other.y + other.height);
        Rect {
            x,
            y,
            width: right - x,
            height: bottom - y,
        }
    }
}

/// Why a message from QEMU was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FrameError {
    #[error("a {width} × {height} surface is larger than the console takes")]
    TooLarge { width: u32, height: u32 },
    #[error("pixel format {0:#010x} is not one the console reads")]
    Format(u32),
    #[error("the row stride is shorter than a row")]
    Stride,
    #[error("fewer pixels came than the size says")]
    ShortData,
    #[error("the rectangle is not inside the surface")]
    OutOfBounds,
}

/// How a pixman format lays out one pixel: its size, and each channel's place and width
/// in the native-endian pixel value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelFormat {
    /// Bytes per pixel: 2 or 4.
    pub bytes: usize,
    red: Channel,
    green: Channel,
    blue: Channel,
    alpha: Channel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Channel {
    shift: u32,
    bits: u32,
}

impl Channel {
    /// This channel of `pixel`, scaled to 0..=255.
    fn read(self, pixel: u32) -> u8 {
        if self.bits == 0 {
            return 0;
        }
        let max = (1_u32 << self.bits) - 1;
        let value = (pixel >> self.shift) & max;
        let scaled = (value * 255 + max / 2) / max;
        u8::try_from(scaled).unwrap_or(u8::MAX)
    }
}

/// pixman's channel orders (`PIXMAN_TYPE_*`).
const TYPE_ARGB: u32 = 2;
const TYPE_ABGR: u32 = 3;
const TYPE_BGRA: u32 = 8;
const TYPE_RGBA: u32 = 9;

/// The pixman format `code` (`bpp << 24 | type << 16 | a << 12 | r << 8 | g << 4 | b`),
/// if the console reads it: 16 or 32 bits per pixel, in one of the four orders above.
pub fn pixel_format(code: u32) -> Option<PixelFormat> {
    let bpp = code >> 24;
    let order = (code >> 16) & 0xff;
    let [a, r, g, b] = [12, 8, 4, 0].map(|shift| (code >> shift) & 0xf);
    if !matches!(bpp, 16 | 32) || a + r + g + b > bpp || r == 0 || g == 0 || b == 0 {
        return None;
    }
    let channel = |shift, bits| Channel { shift, bits };
    let (alpha, red, green, blue) = match order {
        // Blue in the lowest bits, alpha in the highest.
        TYPE_ARGB => (
            channel(b + g + r, a),
            channel(b + g, r),
            channel(b, g),
            channel(0, b),
        ),
        TYPE_ABGR => (
            channel(r + g + b, a),
            channel(0, r),
            channel(r, g),
            channel(r + g, b),
        ),
        // Alpha in the lowest bits, the colours from the top down.
        TYPE_BGRA => (
            channel(0, a),
            channel(bpp - b - g - r, r),
            channel(bpp - b - g, g),
            channel(bpp - b, b),
        ),
        TYPE_RGBA => (
            channel(0, a),
            channel(bpp - r, r),
            channel(bpp - r - g, g),
            channel(bpp - r - g - b, b),
        ),
        _ => return None,
    };
    Some(PixelFormat {
        bytes: usize::try_from(bpp / 8).ok()?,
        red,
        green,
        blue,
        alpha,
    })
}

impl PixelFormat {
    /// The pixel at the start of `bytes`, as RGBA; alpha is kept only when `keep_alpha`
    /// (pointer shapes), and is opaque otherwise (a display has no transparency).
    fn rgba(self, bytes: &[u8], keep_alpha: bool) -> [u8; 4] {
        let pixel = match (self.bytes, bytes) {
            (2, [a, b, ..]) => u32::from(u16::from_ne_bytes([*a, *b])),
            (4, [a, b, c, d, ..]) => u32::from_ne_bytes([*a, *b, *c, *d]),
            _ => 0,
        };
        let alpha = if keep_alpha && self.alpha.bits > 0 {
            self.alpha.read(pixel)
        } else {
            u8::MAX
        };
        [
            self.red.read(pixel),
            self.green.read(pixel),
            self.blue.read(pixel),
            alpha,
        ]
    }
}

/// Where 32-bit pixels with 8-bit colours keep each colour in memory, so they're
/// copied without scaling (the formats QEMU's displays send).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ByteLayout {
    /// Red, green, blue, then the unused byte.
    Rgbx,
    /// Blue, green, red, then the unused byte (x8r8g8b8 on little-endian hosts).
    Bgrx,
    /// The unused byte first, then red, green, blue.
    Xrgb,
    /// The unused byte first, then blue, green, red.
    Xbgr,
}

impl ByteLayout {
    fn rgb(self, pixel: [u8; 4]) -> [u8; 4] {
        let [a, b, c, d] = pixel;
        match self {
            Self::Rgbx => [a, b, c, u8::MAX],
            Self::Bgrx => [c, b, a, u8::MAX],
            Self::Xrgb => [b, c, d, u8::MAX],
            Self::Xbgr => [d, c, b, u8::MAX],
        }
    }
}

impl PixelFormat {
    /// The byte layout, when the pixel is 32 bits with 8-bit colours on byte
    /// boundaries; each colour's byte is found from its mask in this host's order.
    fn byte_layout(self) -> Option<ByteLayout> {
        if self.bytes != 4 {
            return None;
        }
        let at = |channel: Channel| {
            (channel.bits == 8 && channel.shift.is_multiple_of(8) && channel.shift <= 24)
                .then(|| (0xff_u32 << channel.shift).to_ne_bytes())
                .and_then(|mask| mask.iter().position(|byte| *byte == 0xff))
        };
        match (at(self.red)?, at(self.green)?, at(self.blue)?) {
            (0, 1, 2) => Some(ByteLayout::Rgbx),
            (2, 1, 0) => Some(ByteLayout::Bgrx),
            (1, 2, 3) => Some(ByteLayout::Xrgb),
            (3, 2, 1) => Some(ByteLayout::Xbgr),
            _ => None,
        }
    }
}

/// Pixels as QEMU sends them: rows `stride` bytes apart, in pixman format `format`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pixels<'a> {
    pub stride: u32,
    pub format: u32,
    pub data: &'a [u8],
}

/// Converts `width` × `height` of `pixels` into RGBA rows written by
/// `put(row, rgba_row)`. Checks the stride and the data's length first.
fn convert(
    width: u32,
    height: u32,
    pixels: Pixels<'_>,
    keep_alpha: bool,
    mut put: impl FnMut(usize, &[u8]),
) -> Result<(), FrameError> {
    let Pixels {
        stride,
        format,
        data,
    } = pixels;
    let format = pixel_format(format).ok_or(FrameError::Format(format))?;
    let width = usize::try_from(width).map_err(|_| FrameError::OutOfBounds)?;
    let height = usize::try_from(height).map_err(|_| FrameError::OutOfBounds)?;
    let stride = usize::try_from(stride).map_err(|_| FrameError::Stride)?;
    let row_bytes = width
        .checked_mul(format.bytes)
        .ok_or(FrameError::OutOfBounds)?;
    if stride < row_bytes {
        return Err(FrameError::Stride);
    }
    let needed = match height {
        0 => 0,
        rows => stride
            .checked_mul(rows - 1)
            .and_then(|n| n.checked_add(row_bytes))
            .ok_or(FrameError::ShortData)?,
    };
    if data.len() < needed {
        return Err(FrameError::ShortData);
    }
    let mut rgba = vec![0_u8; width * 4];
    let bytes = (!keep_alpha).then(|| format.byte_layout()).flatten();
    for row in 0..height {
        let start = row * stride;
        let source = data.get(start..start + row_bytes).unwrap_or_default();
        let out = rgba.as_chunks_mut::<4>().0.iter_mut();
        match bytes {
            Some(layout) => {
                for (pixel, out) in source.as_chunks::<4>().0.iter().zip(out) {
                    *out = layout.rgb(*pixel);
                }
            }
            None => {
                for (pixel, out) in source.chunks_exact(format.bytes).zip(out) {
                    *out = format.rgba(pixel, keep_alpha);
                }
            }
        }
        put(row, &rgba);
    }
    Ok(())
}

/// The guest's display as RGBA, row after row with no padding.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Frame {
    /// A whole new surface (`Scanout`).
    pub fn scanout(width: u32, height: u32, pixels: Pixels<'_>) -> Result<Frame, FrameError> {
        let count = u64::from(width) * u64::from(height);
        if width > MAX_SIDE || height > MAX_SIDE || count > MAX_PIXELS {
            return Err(FrameError::TooLarge { width, height });
        }
        let row = usize::try_from(width).map_err(|_| FrameError::OutOfBounds)? * 4;
        let mut rgba = vec![0_u8; usize::try_from(count).map_err(|_| FrameError::OutOfBounds)? * 4];
        convert(width, height, pixels, false, |y, line| {
            if let Some(target) = rgba.get_mut(y * row..(y + 1) * row) {
                target.copy_from_slice(line);
            }
        })?;
        Ok(Frame {
            width,
            height,
            rgba,
        })
    }

    /// A rectangle of the current surface (`Update`); returns the part that changed.
    /// The message itself must be whole (sizes positive, enough data for its rows);
    /// the part outside the surface is then dropped. QEMU sends updates for a new
    /// surface before the surface itself (a mode change), and the new surface brings
    /// the whole picture anyway.
    pub fn update(
        &mut self,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        pixels: Pixels<'_>,
    ) -> Result<Option<Rect>, FrameError> {
        let [x, y, width, height] =
            [x, y, width, height].map(|n| u32::try_from(n).map_err(|_| FrameError::OutOfBounds));
        let rect = Rect {
            x: x?,
            y: y?,
            width: width?,
            height: height?,
        };
        if rect.width == 0 || rect.height == 0 || rect.width > MAX_SIDE || rect.height > MAX_SIDE {
            return Err(FrameError::OutOfBounds);
        }
        // What lies inside the surface.
        let visible_width = self.width.saturating_sub(rect.x).min(rect.width);
        let visible_height = self.height.saturating_sub(rect.y).min(rect.height);
        let frame_row = usize::try_from(self.width).map_err(|_| FrameError::OutOfBounds)? * 4;
        let left = usize::try_from(rect.x).map_err(|_| FrameError::OutOfBounds)? * 4;
        let top = usize::try_from(rect.y).map_err(|_| FrameError::OutOfBounds)?;
        let keep = usize::try_from(visible_width).map_err(|_| FrameError::OutOfBounds)? * 4;
        let rows = usize::try_from(visible_height).map_err(|_| FrameError::OutOfBounds)?;
        let rgba = &mut self.rgba;
        // The whole message is checked and read, even the part that is dropped.
        convert(rect.width, rect.height, pixels, false, |row, line| {
            if row >= rows || keep == 0 {
                return;
            }
            let start = (top + row) * frame_row + left;
            let line = line.get(..keep).unwrap_or_default();
            if let Some(target) = rgba.get_mut(start..start + line.len()) {
                target.copy_from_slice(line);
            }
        })?;
        Ok((visible_width > 0 && visible_height > 0).then_some(Rect {
            width: visible_width,
            height: visible_height,
            ..rect
        }))
    }

    /// The RGBA pixels of `rect`, row by row, for a front end to upload just the part
    /// that changed; `None` when `rect` is empty or reaches outside the surface.
    pub fn region(&self, rect: Rect) -> Option<Vec<u8>> {
        let right = rect.x.checked_add(rect.width)?;
        let bottom = rect.y.checked_add(rect.height)?;
        if rect.width == 0 || rect.height == 0 || right > self.width || bottom > self.height {
            return None;
        }
        let frame_row = usize::try_from(self.width).ok()? * 4;
        let left = usize::try_from(rect.x).ok()? * 4;
        let keep = usize::try_from(rect.width).ok()? * 4;
        let top = usize::try_from(rect.y).ok()?;
        let rows = usize::try_from(rect.height).ok()?;
        let mut out = Vec::with_capacity(keep * rows);
        for row in top..top + rows {
            let start = row * frame_row + left;
            out.extend_from_slice(self.rgba.get(start..start + keep)?);
        }
        Some(out)
    }
}

/// The guest's pointer shape, as RGBA with its hot spot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cursor {
    pub width: u32,
    pub height: u32,
    pub hot_x: u32,
    pub hot_y: u32,
    pub rgba: Vec<u8>,
}

/// QEMU's pointer shapes are 32-bit ARGB (pixman `a8r8g8b8`).
pub const CURSOR_FORMAT: u32 = 0x2002_8888;

impl Cursor {
    /// A pointer shape from QEMU (`CursorDefine`), checked.
    pub fn new(
        width: i32,
        height: i32,
        hot_x: i32,
        hot_y: i32,
        data: &[u8],
    ) -> Result<Cursor, FrameError> {
        let [width, height, hot_x, hot_y] = [width, height, hot_x, hot_y]
            .map(|n| u32::try_from(n).map_err(|_| FrameError::OutOfBounds));
        let (width, height, hot_x, hot_y) = (width?, height?, hot_x?, hot_y?);
        if width == 0 || height == 0 || width > MAX_CURSOR_SIDE || height > MAX_CURSOR_SIDE {
            return Err(FrameError::TooLarge { width, height });
        }
        if hot_x >= width || hot_y >= height {
            return Err(FrameError::OutOfBounds);
        }
        let row = usize::try_from(width).map_err(|_| FrameError::OutOfBounds)? * 4;
        let mut rgba =
            vec![0_u8; row * usize::try_from(height).map_err(|_| FrameError::OutOfBounds)?];
        convert(
            width,
            height,
            Pixels {
                stride: width * 4,
                format: CURSOR_FORMAT,
                data,
            },
            true,
            |y, line| {
                if let Some(target) = rgba.get_mut(y * row..(y + 1) * row) {
                    target.copy_from_slice(line);
                }
            },
        )?;
        Ok(Cursor {
            width,
            height,
            hot_x,
            hot_y,
            rgba,
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;

    const XRGB: u32 = 0x2002_0888;
    const RGB565: u32 = 0x1002_0565;
    const XBGR: u32 = 0x2003_0888;
    const BGRX: u32 = 0x2008_0888;

    fn px(stride: u32, format: u32, data: &[u8]) -> Pixels<'_> {
        Pixels {
            stride,
            format,
            data,
        }
    }

    fn xrgb(pixels: &[u32]) -> Vec<u8> {
        pixels.iter().flat_map(|p| p.to_ne_bytes()).collect()
    }

    #[test]
    fn pixman_formats_read_in_every_order() {
        let red = 0x00ff_0000_u32;
        let frame = Frame::scanout(1, 1, px(4, XRGB, &xrgb(&[red]))).unwrap();
        assert_eq!(frame.rgba, [255, 0, 0, 255]);
        let frame = Frame::scanout(1, 1, px(4, XBGR, &xrgb(&[0x0000_00ff]))).unwrap();
        assert_eq!(frame.rgba, [255, 0, 0, 255], "red lowest in ABGR");
        let frame = Frame::scanout(1, 1, px(4, BGRX, &xrgb(&[0xff00_0000]))).unwrap();
        assert_eq!(frame.rgba, [0, 0, 255, 255], "blue highest in BGRA");
        let green565 = 0b0000_0111_1110_0000_u16; // 5-6-5: green in the middle six bits
        let frame = Frame::scanout(1, 1, px(2, RGB565, &green565.to_ne_bytes())).unwrap();
        assert_eq!(frame.rgba, [0, 255, 0, 255]);
        // A display is opaque, whatever the alpha bits say.
        let frame = Frame::scanout(1, 1, px(4, CURSOR_FORMAT, &xrgb(&[0x0000_ff00]))).unwrap();
        assert_eq!(frame.rgba, [0, 255, 0, 255]);
        for unknown in [0, 0x1801_0888, 0x2005_0888, 0x2002_0000, 0x0802_0332] {
            assert_eq!(pixel_format(unknown), None, "{unknown:#x}");
        }
    }

    #[test]
    fn byte_layouts_copy_the_same_colours_as_the_general_path() {
        const RGBX: u32 = 0x2009_0888;
        let pixels: Vec<u32> = (0..64_u32)
            .map(|n| n.wrapping_mul(0x9e37_79b9) ^ 0x1234_5678)
            .collect();
        let data = xrgb(&pixels);
        for (code, layout) in [
            (XRGB, ByteLayout::Bgrx),
            (XBGR, ByteLayout::Rgbx),
            (BGRX, ByteLayout::Xrgb),
            (RGBX, ByteLayout::Xbgr),
        ] {
            let format = pixel_format(code).unwrap();
            let expected = if cfg!(target_endian = "little") {
                layout
            } else {
                // The same masks sit at the other end of the word.
                match layout {
                    ByteLayout::Bgrx => ByteLayout::Xrgb,
                    ByteLayout::Rgbx => ByteLayout::Xbgr,
                    ByteLayout::Xrgb => ByteLayout::Bgrx,
                    ByteLayout::Xbgr => ByteLayout::Rgbx,
                }
            };
            assert_eq!(format.byte_layout(), Some(expected), "{code:#x}");
            let frame = Frame::scanout(8, 8, px(32, code, &data)).unwrap();
            let general: Vec<u8> = data
                .as_chunks::<4>()
                .0
                .iter()
                .flat_map(|pixel| format.rgba(pixel, false))
                .collect();
            assert_eq!(frame.rgba, general, "{code:#x}");
        }
        // Not 8-bit colours on byte boundaries: the general path reads them.
        for code in [RGB565, 0x2002_2aaa] {
            assert_eq!(pixel_format(code).unwrap().byte_layout(), None, "{code:#x}");
        }
        let ten_bit = 0x3ff0_0000_u32; // a2r10g10b10: red at full
        let frame = Frame::scanout(1, 1, px(4, 0x2002_2aaa, &xrgb(&[ten_bit]))).unwrap();
        assert_eq!(frame.rgba, [255, 0, 0, 255]);
    }

    #[test]
    fn strides_skip_padding_and_updates_land_in_place() {
        // 2 × 2, with 4 bytes of padding after each row.
        let mut data = xrgb(&[0x00ff_0000, 0x0000_ff00]);
        data.extend([0; 4]);
        data.extend(xrgb(&[0x0000_00ff, 0x00ff_ffff]));
        let mut frame = Frame::scanout(2, 2, px(12, XRGB, &data)).unwrap();
        assert_eq!(&frame.rgba[12..16], [255, 255, 255, 255]);
        let changed = frame
            .update(1, 0, 1, 2, px(4, XRGB, &xrgb(&[0, 0])))
            .unwrap();
        assert_eq!(
            changed,
            Some(Rect {
                x: 1,
                y: 0,
                width: 1,
                height: 2
            })
        );
        assert_eq!(&frame.rgba[4..8], [0, 0, 0, 255]);
        assert_eq!(&frame.rgba[12..16], [0, 0, 0, 255]);
        assert_eq!(&frame.rgba[0..4], [255, 0, 0, 255], "the rest stays");
    }

    #[test]
    fn hostile_messages_are_refused_not_followed() {
        let data = vec![0_u8; 64];
        assert!(matches!(
            Frame::scanout(MAX_SIDE + 1, 1, px(0, XRGB, &[])),
            Err(FrameError::TooLarge { .. })
        ));
        assert!(matches!(
            Frame::scanout(16_384, 16_384, px(0, XRGB, &[])),
            Err(FrameError::TooLarge { .. })
        ));
        assert_eq!(
            Frame::scanout(4, 1, px(8, XRGB, &data)),
            Err(FrameError::Stride)
        );
        assert_eq!(
            Frame::scanout(4, 4, px(16, XRGB, &data[..60])),
            Err(FrameError::ShortData)
        );
        assert_eq!(
            Frame::scanout(2, 2, px(8, 0x1234, &data)),
            Err(FrameError::Format(0x1234))
        );
        assert_eq!(
            Frame::scanout(2, 2, px(u32::MAX, XRGB, &data)),
            Err(FrameError::ShortData)
        );
        let mut frame = Frame::scanout(4, 4, px(16, XRGB, &data)).unwrap();
        for (x, y, w, h) in [(-1, 0, 1, 1), (0, -1, 1, 1), (0, 0, 0, 1), (0, 0, 1, -3)] {
            assert_eq!(
                frame.update(x, y, w, h, px(4, XRGB, &data)),
                Err(FrameError::OutOfBounds),
                "{x} {y} {w} {h}"
            );
        }
        // Whole messages that reach past the surface are cut to it.
        assert_eq!(
            frame.update(3, 3, 2, 2, px(8, XRGB, &data)),
            Ok(Some(Rect {
                x: 3,
                y: 3,
                width: 1,
                height: 1
            }))
        );
        assert_eq!(
            frame.update(i32::MAX, 0, 1, 1, px(4, XRGB, &data)),
            Ok(None)
        );
        // ... but a message short of its own data is still refused.
        assert_eq!(
            frame.update(3, 3, 2, 2, px(8, XRGB, &data[..8])),
            Err(FrameError::ShortData)
        );
        // An empty surface is allowed: the guest turned its display off.
        assert_eq!(
            Frame::scanout(0, 0, px(0, XRGB, &[])).unwrap().rgba,
            Vec::<u8>::new()
        );
    }

    #[test]
    fn pointer_shapes_keep_their_alpha_and_are_checked() {
        let cursor = Cursor::new(1, 2, 0, 1, &xrgb(&[0x80ff_0000, 0x0000_0000])).unwrap();
        assert_eq!(cursor.rgba, [255, 0, 0, 128, 0, 0, 0, 0]);
        assert!(
            Cursor::new(1, 1, 1, 0, &xrgb(&[0])).is_err(),
            "hot spot outside"
        );
        assert!(Cursor::new(1024, 1, 0, 0, &[]).is_err());
        assert!(Cursor::new(2, 2, 0, 0, &xrgb(&[0])).is_err(), "short data");
        assert!(Cursor::new(-1, 1, 0, 0, &[]).is_err());
    }

    #[test]
    fn dirty_rectangles_grow_to_hold_both() {
        let a = Rect {
            x: 1,
            y: 1,
            width: 2,
            height: 2,
        };
        let b = Rect {
            x: 5,
            y: 0,
            width: 1,
            height: 1,
        };
        assert_eq!(
            a.union(b),
            Rect {
                x: 1,
                y: 0,
                width: 5,
                height: 3
            }
        );
    }

    #[test]
    fn a_region_is_cut_from_the_surface() {
        // 3 × 2: pixel n has red n.
        let data: Vec<u8> = (0..6_u8).flat_map(|n| [0, 0, n, 0]).collect();
        let frame = Frame::scanout(
            3,
            2,
            Pixels {
                stride: 12,
                format: XRGB,
                data: &data,
            },
        )
        .unwrap();
        let red = |rect| {
            frame.region(rect).map(|rgba| {
                rgba.as_chunks::<4>()
                    .0
                    .iter()
                    .map(|p| p[0])
                    .collect::<Vec<_>>()
            })
        };
        let rect = |x, y, width, height| Rect {
            x,
            y,
            width,
            height,
        };
        assert_eq!(red(rect(1, 0, 2, 2)), Some(vec![1, 2, 4, 5]));
        assert_eq!(red(rect(0, 1, 3, 1)), Some(vec![3, 4, 5]));
        assert_eq!(red(rect(2, 1, 2, 1)), None, "past the right edge");
        assert_eq!(red(rect(0, 0, 0, 1)), None, "empty");
        assert_eq!(red(rect(u32::MAX, 0, 2, 1)), None, "overflowing");
    }
}
