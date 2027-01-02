//! RFB 3.8 RGBA8888 framebuffer and rectangle decoder (`Spec 014.3` §2.3.1).
//!
//! Negotiated pixel format: 32-bit true-color little-endian with R-shift=0, G-shift=8,
//! B-shift=16 (direct `RGBA8888` for Flutter `ui.decodeImageFromPixels`), where ZRLE
//! CPIXELs are 3-byte `[R, G, B]` tuples.
//!
//! Supported encodings:
//! - `0`   (`Raw`)
//! - `1`   (`CopyRect`)
//! - `6`   (`Zlib`, persistent zlib stream)
//! - `16`  (`ZRLE`, persistent zlib stream with 64×64 tiles & all 5 sub-encodings)
//! - `-223` (`DesktopSize` pseudo-encoding)

use flate2::{Decompress, FlushDecompress, Status};

pub const ENCODING_RAW: i32 = 0;
pub const ENCODING_COPYRECT: i32 = 1;
pub const ENCODING_ZLIB: i32 = 6;
pub const ENCODING_ZRLE: i32 = 16;
pub const ENCODING_DESKTOP_SIZE: i32 = -223;

/// Hard upper bound for a single framebuffer (8192×4320×4 ≈ 141 MiB capped at 64 MiB).
pub const MAX_FRAMEBUFFER_BYTES: usize = 64 * 1024 * 1024;
/// Hard upper bound for a single decompressed Zlib/ZRLE rectangle payload (32 MiB).
pub const MAX_DECOMPRESSED_RECT_BYTES: usize = 32 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RectHeader {
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
    pub encoding: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    InvalidDimensions {
        width: u16,
        height: u16,
    },
    RectOutOfBounds {
        x: u16,
        y: u16,
        w: u16,
        h: u16,
        fb_w: u16,
        fb_h: u16,
    },
    UnsupportedEncoding(i32),
    TruncatedPayload(&'static str),
    DecompressFailed(String),
    InvalidZrleSubencoding(u8),
    InvalidPaletteIndex {
        index: usize,
        palette_len: usize,
    },
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidDimensions { width, height } => {
                write!(f, "invalid framebuffer dimensions {width}x{height}")
            }
            Self::RectOutOfBounds {
                x,
                y,
                w,
                h,
                fb_w,
                fb_h,
            } => write!(
                f,
                "rectangle ({x},{y} {w}x{h}) exceeds framebuffer {fb_w}x{fb_h}"
            ),
            Self::UnsupportedEncoding(enc) => write!(f, "unsupported RFB encoding {enc}"),
            Self::TruncatedPayload(ctx) => write!(f, "truncated RFB payload: {ctx}"),
            Self::DecompressFailed(msg) => write!(f, "zlib decompression failed: {msg}"),
            Self::InvalidZrleSubencoding(sub) => write!(f, "invalid ZRLE subencoding {sub}"),
            Self::InvalidPaletteIndex { index, palette_len } => {
                write!(f, "ZRLE palette index {index} >= {palette_len}")
            }
        }
    }
}

impl std::error::Error for DecodeError {}

/// Persistent RGBA8888 framebuffer with connection-scoped Zlib & ZRLE inflate streams.
pub struct RfbFramebuffer {
    width: u16,
    height: u16,
    rgba: Vec<u8>,
    zlib_inflater: Decompress,
    zrle_inflater: Decompress,
}

impl RfbFramebuffer {
    pub fn new(width: u16, height: u16) -> Result<Self, DecodeError> {
        let len = checked_fb_bytes(width, height)?;
        let mut rgba = vec![0u8; len];
        // Initialize opaque dark backdrop.
        for px in rgba.chunks_exact_mut(4) {
            px[0] = 0x13;
            px[1] = 0x1A;
            px[2] = 0x2C;
            px[3] = 0xFF;
        }
        Ok(Self {
            width,
            height,
            rgba,
            zlib_inflater: Decompress::new(true),
            zrle_inflater: Decompress::new(true),
        })
    }

    pub const fn width(&self) -> u16 {
        self.width
    }

    pub const fn height(&self) -> u16 {
        self.height
    }

    pub fn rgba(&self) -> &[u8] {
        &self.rgba
    }

    pub fn resize(&mut self, width: u16, height: u16) -> Result<(), DecodeError> {
        let len = checked_fb_bytes(width, height)?;
        self.width = width;
        self.height = height;
        self.rgba.resize(len, 0);
        for px in self.rgba.chunks_exact_mut(4) {
            px[0] = 0x13;
            px[1] = 0x1A;
            px[2] = 0x2C;
            px[3] = 0xFF;
        }
        Ok(())
    }

    pub(crate) fn validate_rect(&self, x: u16, y: u16, w: u16, h: u16) -> Result<(), DecodeError> {
        let end_x = u32::from(x) + u32::from(w);
        let end_y = u32::from(y) + u32::from(h);
        if end_x > u32::from(self.width) || end_y > u32::from(self.height) {
            return Err(DecodeError::RectOutOfBounds {
                x,
                y,
                w,
                h,
                fb_w: self.width,
                fb_h: self.height,
            });
        }
        Ok(())
    }

    /// Apply a `Raw (0)` rectangle whose bytes are 32-bit RGBA (alpha normalized to 255).
    pub fn apply_raw(&mut self, rect: &RectHeader, payload: &[u8]) -> Result<(), DecodeError> {
        self.validate_rect(rect.x, rect.y, rect.width, rect.height)?;
        let expected = usize::from(rect.width) * usize::from(rect.height) * 4;
        if payload.len() != expected {
            return Err(DecodeError::TruncatedPayload("raw rect length mismatch"));
        }
        if rect.width == 0 || rect.height == 0 {
            return Ok(());
        }
        let fb_stride = usize::from(self.width) * 4;
        let row_bytes = usize::from(rect.width) * 4;
        for row in 0..usize::from(rect.height) {
            let dst_start = (usize::from(rect.y) + row) * fb_stride + usize::from(rect.x) * 4;
            let src_start = row * row_bytes;
            let dst_row = &mut self.rgba[dst_start..dst_start + row_bytes];
            let src_row = &payload[src_start..src_start + row_bytes];
            dst_row.copy_from_slice(src_row);
            for px in dst_row.chunks_exact_mut(4) {
                px[3] = 0xFF;
            }
        }
        Ok(())
    }

    /// Apply a `CopyRect (1)` rectangle safely even when source and destination overlap.
    pub fn apply_copy_rect(
        &mut self,
        rect: &RectHeader,
        src_x: u16,
        src_y: u16,
    ) -> Result<(), DecodeError> {
        self.validate_rect(rect.x, rect.y, rect.width, rect.height)?;
        self.validate_rect(src_x, src_y, rect.width, rect.height)?;
        if rect.width == 0 || rect.height == 0 || (src_x == rect.x && src_y == rect.y) {
            return Ok(());
        }
        let fb_stride = usize::from(self.width) * 4;
        let row_bytes = usize::from(rect.width) * 4;
        let mut scratch = vec![0u8; usize::from(rect.height) * row_bytes];
        for row in 0..usize::from(rect.height) {
            let s = (usize::from(src_y) + row) * fb_stride + usize::from(src_x) * 4;
            scratch[row * row_bytes..(row + 1) * row_bytes]
                .copy_from_slice(&self.rgba[s..s + row_bytes]);
        }
        for row in 0..usize::from(rect.height) {
            let d = (usize::from(rect.y) + row) * fb_stride + usize::from(rect.x) * 4;
            self.rgba[d..d + row_bytes]
                .copy_from_slice(&scratch[row * row_bytes..(row + 1) * row_bytes]);
        }
        Ok(())
    }

    /// Apply a `Zlib (6)` rectangle using the connection-persistent zlib inflate stream.
    pub fn apply_zlib(&mut self, rect: &RectHeader, compressed: &[u8]) -> Result<(), DecodeError> {
        self.validate_rect(rect.x, rect.y, rect.width, rect.height)?;
        let expected = usize::from(rect.width) * usize::from(rect.height) * 4;
        let raw = inflate_sync(&mut self.zlib_inflater, compressed, expected.max(1024))?;
        self.apply_raw(rect, &raw)
    }

    /// Apply a `ZRLE (16)` rectangle (RFC 6143 §7.7.6) with 3-byte RGB CPIXELs.
    pub fn apply_zrle(&mut self, rect: &RectHeader, compressed: &[u8]) -> Result<(), DecodeError> {
        self.validate_rect(rect.x, rect.y, rect.width, rect.height)?;
        if rect.width == 0 || rect.height == 0 {
            // Still feed compressed bytes if any to preserve persistent zlib stream state.
            if !compressed.is_empty() {
                let _ = inflate_sync(&mut self.zrle_inflater, compressed, 1024)?;
            }
            return Ok(());
        }
        let max_out = (usize::from(rect.width) * usize::from(rect.height) * 4 + 4096)
            .min(MAX_DECOMPRESSED_RECT_BYTES);
        let data = inflate_sync(&mut self.zrle_inflater, compressed, max_out)?;
        let mut cursor = SliceReader::new(&data);

        let fb_w = usize::from(self.width);
        let rx = usize::from(rect.x);
        let ry = usize::from(rect.y);
        let rw = usize::from(rect.width);
        let rh = usize::from(rect.height);

        let mut ty = 0usize;
        while ty < rh {
            let th = (rh - ty).min(64);
            let mut tx = 0usize;
            while tx < rw {
                let tw = (rw - tx).min(64);
                let sub = cursor.read_u8("zrle tile subencoding")?;
                self.decode_zrle_tile(rx + tx, ry + ty, tw, th, fb_w, sub, &mut cursor)?;
                tx += 64;
            }
            ty += 64;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn decode_zrle_tile(
        &mut self,
        tile_x: usize,
        tile_y: usize,
        tw: usize,
        th: usize,
        fb_w: usize,
        sub: u8,
        cursor: &mut SliceReader<'_>,
    ) -> Result<(), DecodeError> {
        let tile_pixels = tw * th;
        match sub {
            // 0: Raw CPIXELs
            0 => {
                for dy in 0..th {
                    let row_base = ((tile_y + dy) * fb_w + tile_x) * 4;
                    for dx in 0..tw {
                        let [r, g, b] = cursor.read_cpixel()?;
                        let off = row_base + dx * 4;
                        self.rgba[off] = r;
                        self.rgba[off + 1] = g;
                        self.rgba[off + 2] = b;
                        self.rgba[off + 3] = 0xFF;
                    }
                }
            }
            // 1: Solid tile
            1 => {
                let [r, g, b] = cursor.read_cpixel()?;
                for dy in 0..th {
                    let row_base = ((tile_y + dy) * fb_w + tile_x) * 4;
                    for dx in 0..tw {
                        let off = row_base + dx * 4;
                        self.rgba[off] = r;
                        self.rgba[off + 1] = g;
                        self.rgba[off + 2] = b;
                        self.rgba[off + 3] = 0xFF;
                    }
                }
            }
            // 2..=16: Packed palette
            2..=16 => {
                let pal_len = usize::from(sub);
                let mut palette = [[0u8; 3]; 16];
                for entry in palette.iter_mut().take(pal_len) {
                    *entry = cursor.read_cpixel()?;
                }
                let bpp: usize = if pal_len == 2 {
                    1
                } else if pal_len <= 4 {
                    2
                } else {
                    4
                };
                let mask = (1u8 << bpp) - 1;
                let pixels_per_byte = 8 / bpp;
                let row_packed_bytes = tw.div_ceil(pixels_per_byte);
                for dy in 0..th {
                    let packed = cursor.read_slice(row_packed_bytes, "zrle packed palette row")?;
                    let row_base = ((tile_y + dy) * fb_w + tile_x) * 4;
                    for dx in 0..tw {
                        let byte = packed[dx / pixels_per_byte];
                        let shift = 8 - bpp * ((dx % pixels_per_byte) + 1);
                        let idx = usize::from((byte >> shift) & mask);
                        if idx >= pal_len {
                            return Err(DecodeError::InvalidPaletteIndex {
                                index: idx,
                                palette_len: pal_len,
                            });
                        }
                        let [r, g, b] = palette[idx];
                        let off = row_base + dx * 4;
                        self.rgba[off] = r;
                        self.rgba[off + 1] = g;
                        self.rgba[off + 2] = b;
                        self.rgba[off + 3] = 0xFF;
                    }
                }
            }
            // 128: Plain RLE
            128 => {
                let mut written = 0usize;
                while written < tile_pixels {
                    let [r, g, b] = cursor.read_cpixel()?;
                    let run_len = cursor.read_rle_length()?;
                    if written + run_len > tile_pixels {
                        return Err(DecodeError::TruncatedPayload("zrle plain rle overflow"));
                    }
                    self.write_tile_run(tile_x, tile_y, tw, fb_w, written, run_len, [r, g, b]);
                    written += run_len;
                }
            }
            // 130..=255: Palette RLE
            130..=255 => {
                let pal_len = usize::from(sub - 128);
                let mut palette = vec![[0u8; 3]; pal_len];
                for entry in &mut palette {
                    *entry = cursor.read_cpixel()?;
                }
                let mut written = 0usize;
                while written < tile_pixels {
                    let raw_idx = cursor.read_u8("zrle palette rle index")?;
                    let is_run = (raw_idx & 0x80) != 0;
                    let idx = usize::from(raw_idx & 0x7F);
                    if idx >= pal_len {
                        return Err(DecodeError::InvalidPaletteIndex {
                            index: idx,
                            palette_len: pal_len,
                        });
                    }
                    let run_len = if is_run { cursor.read_rle_length()? } else { 1 };
                    if written + run_len > tile_pixels {
                        return Err(DecodeError::TruncatedPayload("zrle palette rle overflow"));
                    }
                    self.write_tile_run(tile_x, tile_y, tw, fb_w, written, run_len, palette[idx]);
                    written += run_len;
                }
            }
            other => return Err(DecodeError::InvalidZrleSubencoding(other)),
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn write_tile_run(
        &mut self,
        tile_x: usize,
        tile_y: usize,
        tw: usize,
        fb_w: usize,
        start_idx: usize,
        run_len: usize,
        rgb: [u8; 3],
    ) {
        for i in start_idx..start_idx + run_len {
            let dy = i / tw;
            let dx = i % tw;
            let off = ((tile_y + dy) * fb_w + (tile_x + dx)) * 4;
            self.rgba[off] = rgb[0];
            self.rgba[off + 1] = rgb[1];
            self.rgba[off + 2] = rgb[2];
            self.rgba[off + 3] = 0xFF;
        }
    }
}

fn checked_fb_bytes(width: u16, height: u16) -> Result<usize, DecodeError> {
    if width == 0 || height == 0 {
        return Err(DecodeError::InvalidDimensions { width, height });
    }
    let bytes = usize::from(width)
        .checked_mul(usize::from(height))
        .and_then(|px| px.checked_mul(4))
        .ok_or(DecodeError::InvalidDimensions { width, height })?;
    if bytes > MAX_FRAMEBUFFER_BYTES {
        return Err(DecodeError::InvalidDimensions { width, height });
    }
    Ok(bytes)
}

/// Inflate a single `Z_SYNC_FLUSH`-terminated block on a connection-persistent zlib stream.
pub fn inflate_sync(
    inflater: &mut Decompress,
    input: &[u8],
    max_output: usize,
) -> Result<Vec<u8>, DecodeError> {
    let mut out = Vec::with_capacity(input.len().saturating_mul(3).min(max_output));
    let mut chunk = [0u8; 16 * 1024];
    let mut in_offset = 0usize;

    loop {
        let before_in = inflater.total_in();
        let before_out = inflater.total_out();
        let status = inflater
            .decompress(&input[in_offset..], &mut chunk, FlushDecompress::Sync)
            .map_err(|e| DecodeError::DecompressFailed(e.to_string()))?;
        let consumed = (inflater.total_in() - before_in) as usize;
        let produced = (inflater.total_out() - before_out) as usize;
        in_offset += consumed;

        if produced > 0 {
            if out.len() + produced > max_output {
                return Err(DecodeError::DecompressFailed(format!(
                    "decompressed payload exceeds {max_output} bytes"
                )));
            }
            out.extend_from_slice(&chunk[..produced]);
        }

        match status {
            Status::StreamEnd => break,
            Status::Ok | Status::BufError => {
                // Finished when all input is consumed and the output scratch buffer was not filled.
                if in_offset >= input.len() && produced < chunk.len() {
                    break;
                }
                if consumed == 0 && produced == 0 {
                    break;
                }
            }
        }
    }
    Ok(out)
}

struct SliceReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> SliceReader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn read_u8(&mut self, ctx: &'static str) -> Result<u8, DecodeError> {
        if self.pos >= self.buf.len() {
            return Err(DecodeError::TruncatedPayload(ctx));
        }
        let b = self.buf[self.pos];
        self.pos += 1;
        Ok(b)
    }

    fn read_slice(&mut self, len: usize, ctx: &'static str) -> Result<&'a [u8], DecodeError> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or(DecodeError::TruncatedPayload(ctx))?;
        if end > self.buf.len() {
            return Err(DecodeError::TruncatedPayload(ctx));
        }
        let slice = &self.buf[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    fn read_cpixel(&mut self) -> Result<[u8; 3], DecodeError> {
        let s = self.read_slice(3, "zrle cpixel")?;
        Ok([s[0], s[1], s[2]])
    }

    fn read_rle_length(&mut self) -> Result<usize, DecodeError> {
        let mut len = 1usize;
        loop {
            let b = self.read_u8("zrle rle length")?;
            len = len
                .checked_add(usize::from(b))
                .ok_or(DecodeError::TruncatedPayload("zrle rle length overflow"))?;
            if b < 255 {
                break;
            }
        }
        Ok(len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Compress, Compression, FlushCompress};

    fn compress_sync(comp: &mut Compress, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut buf = [0u8; 8192];
        let mut in_off = 0usize;
        loop {
            let bi = comp.total_in();
            let bo = comp.total_out();
            let _ = comp
                .compress(&data[in_off..], &mut buf, FlushCompress::Sync)
                .unwrap();
            let ci = (comp.total_in() - bi) as usize;
            let co = (comp.total_out() - bo) as usize;
            in_off += ci;
            out.extend_from_slice(&buf[..co]);
            if in_off >= data.len() && co < buf.len() {
                break;
            }
        }
        out
    }

    fn pixel_at(fb: &RfbFramebuffer, x: usize, y: usize) -> [u8; 4] {
        let off = (y * usize::from(fb.width()) + x) * 4;
        fb.rgba()[off..off + 4].try_into().unwrap()
    }

    #[test]
    fn raw_and_copyrect_decode_accurately_including_overlap() {
        let mut fb = RfbFramebuffer::new(4, 4).unwrap();
        let raw_rect = RectHeader {
            x: 0,
            y: 0,
            width: 2,
            height: 2,
            encoding: ENCODING_RAW,
        };
        // Alpha bytes intentionally 0 to verify normalization to 0xFF.
        let payload = [
            10, 20, 30, 0, 40, 50, 60, 0, // row 0
            70, 80, 90, 0, 100, 110, 120, 0, // row 1
        ];
        fb.apply_raw(&raw_rect, &payload).unwrap();
        assert_eq!(pixel_at(&fb, 0, 0), [10, 20, 30, 255]);
        assert_eq!(pixel_at(&fb, 1, 1), [100, 110, 120, 255]);

        // Overlapping CopyRect (0,0 2x2) -> (1,1 2x2)
        let copy_rect = RectHeader {
            x: 1,
            y: 1,
            width: 2,
            height: 2,
            encoding: ENCODING_COPYRECT,
        };
        fb.apply_copy_rect(&copy_rect, 0, 0).unwrap();
        assert_eq!(pixel_at(&fb, 1, 1), [10, 20, 30, 255]);
        assert_eq!(pixel_at(&fb, 2, 2), [100, 110, 120, 255]);
    }

    #[test]
    fn persistent_zlib_stream_works_across_multiple_frames() {
        let mut fb = RfbFramebuffer::new(4, 2).unwrap();
        let mut comp = Compress::new(Compression::fast(), true);

        let rect1 = RectHeader {
            x: 0,
            y: 0,
            width: 2,
            height: 1,
            encoding: ENCODING_ZLIB,
        };
        let p1 = [1, 2, 3, 0, 4, 5, 6, 0];
        let z1 = compress_sync(&mut comp, &p1);
        fb.apply_zlib(&rect1, &z1).unwrap();
        assert_eq!(pixel_at(&fb, 0, 0), [1, 2, 3, 255]);
        assert_eq!(pixel_at(&fb, 1, 0), [4, 5, 6, 255]);

        let rect2 = RectHeader {
            x: 2,
            y: 1,
            width: 2,
            height: 1,
            encoding: ENCODING_ZLIB,
        };
        let p2 = [9, 8, 7, 0, 6, 5, 4, 0];
        let z2 = compress_sync(&mut comp, &p2);
        fb.apply_zlib(&rect2, &z2).unwrap();
        assert_eq!(pixel_at(&fb, 2, 1), [9, 8, 7, 255]);
        assert_eq!(pixel_at(&fb, 3, 1), [6, 5, 4, 255]);
    }

    #[test]
    fn zrle_decodes_all_five_subencodings_and_resize() {
        let mut fb = RfbFramebuffer::new(8, 4).unwrap();
        let mut comp = Compress::new(Compression::fast(), true);

        // 1. Solid tile (subencoding=1)
        let rect = RectHeader {
            x: 0,
            y: 0,
            width: 4,
            height: 2,
            encoding: ENCODING_ZRLE,
        };
        let solid_raw = [1u8, 11, 22, 33];
        let z = compress_sync(&mut comp, &solid_raw);
        fb.apply_zrle(&rect, &z).unwrap();
        assert_eq!(pixel_at(&fb, 3, 1), [11, 22, 33, 255]);

        // 2. Packed palette (subencoding=2 -> 1bpp)
        let packed_raw = [
            2u8, // palette size 2
            10,
            0,
            0, // idx 0: red
            0,
            20,
            0,           // idx 1: green
            0b1010_0000, // row 0: 1,0,1,0
            0b0101_0000, // row 1: 0,1,0,1
        ];
        let z = compress_sync(&mut comp, &packed_raw);
        fb.apply_zrle(&rect, &z).unwrap();
        assert_eq!(pixel_at(&fb, 0, 0), [0, 20, 0, 255]);
        assert_eq!(pixel_at(&fb, 1, 0), [10, 0, 0, 255]);
        assert_eq!(pixel_at(&fb, 1, 1), [0, 20, 0, 255]);

        // 3. Plain RLE (subencoding=128): 5 pixels blue, 3 pixels yellow
        let plain_rle = [
            128u8, // plain RLE
            0, 0, 200, 4, // run len = 1 + 4 = 5
            200, 200, 0, 2, // run len = 1 + 2 = 3
        ];
        let z = compress_sync(&mut comp, &plain_rle);
        fb.apply_zrle(&rect, &z).unwrap();
        assert_eq!(pixel_at(&fb, 0, 1), [0, 0, 200, 255]); // pixel index 4
        assert_eq!(pixel_at(&fb, 1, 1), [200, 200, 0, 255]); // pixel index 5

        // 4. Palette RLE (subencoding=130 -> palette size 2)
        let pal_rle = [
            130u8, // palette size 2
            5, 6, 7, // idx 0
            8, 9, 10,   // idx 1
            0x00, // single idx 0 (px 0)
            0x81, 6, // run of 1+6=7 idx 1 (px 1..=7)
        ];
        let z = compress_sync(&mut comp, &pal_rle);
        fb.apply_zrle(&rect, &z).unwrap();
        assert_eq!(pixel_at(&fb, 0, 0), [5, 6, 7, 255]);
        assert_eq!(pixel_at(&fb, 3, 1), [8, 9, 10, 255]);

        // 5. Raw tile (subencoding=0) on 2x1
        let raw_tile_rect = RectHeader {
            x: 4,
            y: 0,
            width: 2,
            height: 1,
            encoding: ENCODING_ZRLE,
        };
        let raw_tile = [0u8, 1, 2, 3, 4, 5, 6];
        let z = compress_sync(&mut comp, &raw_tile);
        fb.apply_zrle(&raw_tile_rect, &z).unwrap();
        assert_eq!(pixel_at(&fb, 4, 0), [1, 2, 3, 255]);
        assert_eq!(pixel_at(&fb, 5, 0), [4, 5, 6, 255]);

        // 6. DesktopSize resize & out-of-bounds rejection
        fb.resize(16, 12).unwrap();
        assert_eq!((fb.width(), fb.height()), (16, 12));
        let oob = RectHeader {
            x: 15,
            y: 0,
            width: 2,
            height: 1,
            encoding: ENCODING_RAW,
        };
        assert!(matches!(
            fb.apply_raw(&oob, &[0u8; 8]),
            Err(DecodeError::RectOutOfBounds { .. })
        ));
    }
}
