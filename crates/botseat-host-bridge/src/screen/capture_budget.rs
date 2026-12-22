//! 1280px max-width downscaling and 250 KB stepped-quality standard Baseline JPEG encoder
//! (`70 -> 55 -> 40`, then `0.75x` width reduction down to `320px`) (`FP-090`).
//!
//! Self-contained pure Rust ITU-T T.81 Baseline DCT JPEG encoder (YCbCr 4:4:4, standard Annex K
//! quantization & Huffman tables) with zero third-party license conflicts.

use botseat_core::CoreError;
use botseat_core::host_bridge::{
    JPEG_QUALITY_LADDER, MAX_SCREEN_FRAME_BYTES, MAX_SCREEN_WIDTH, MIN_SCREEN_WIDTH, SAMPLE_LEN,
    downsample_luma_grid,
};

/// Raw captured 4-byte-per-pixel RGBA frame enabling lazy JPEG encoding (zero JPEG CPU cost
/// when the change-gated pixel diff filter drops an unchanged or jitter-only frame).
#[derive(Debug, Clone)]
pub struct RawRgbaFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl RawRgbaFrame {
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Result<Self, CoreError> {
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .ok_or_else(|| CoreError::validation("invalid_frame_buffer", "Frame size overflow"))?;
        if width == 0 || height == 0 || rgba.len() < expected {
            return Err(CoreError::validation(
                "invalid_frame_buffer",
                "RGBA buffer smaller than width * height * 4",
            ));
        }
        Ok(Self {
            width,
            height,
            rgba,
        })
    }

    pub fn luma_sample(&self) -> Result<[u8; SAMPLE_LEN], CoreError> {
        downsample_luma_grid(&self.rgba, self.width, self.height)
    }
}

#[derive(Debug, Clone)]
pub struct EncodedJpegFrame {
    pub jpeg: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub quality: u8,
}

/// Downscale an RGBA frame to fit `max_width` without upscaling narrower displays.
pub fn scale_rgba_to_max_width(frame: &RawRgbaFrame, max_width: u32) -> RawRgbaFrame {
    if frame.width <= max_width || max_width == 0 {
        return frame.clone();
    }
    let dst_w = max_width.max(1);
    let dst_h = (((u64::from(frame.height) * u64::from(dst_w)) + (u64::from(frame.width) / 2))
        / u64::from(frame.width))
    .max(1) as u32;

    let mut dst = vec![0u8; (dst_w as usize) * (dst_h as usize) * 4];
    let sw = frame.width as usize;
    let sh = frame.height as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;

    for y in 0..dh {
        let sy = ((y * sh) + (sh / (2 * dh))).min(sh - 1);
        for x in 0..dw {
            let sx = ((x * sw) + (sw / (2 * dw))).min(sw - 1);
            let s_off = (sy * sw + sx) * 4;
            let d_off = (y * dw + x) * 4;
            dst[d_off..d_off + 4].copy_from_slice(&frame.rgba[s_off..s_off + 4]);
        }
    }

    RawRgbaFrame {
        width: dst_w,
        height: dst_h,
        rgba: dst,
    }
}

/// Encode `frame` to standard Baseline JPEG strictly `<= max_bytes` (default `250 KB` / `256,000 B`):
/// 1. Downscale to `<= 1280px` width (preserving narrower displays without upscaling).
/// 2. Try JPEG qualities `70 -> 55 -> 40`.
/// 3. If still over budget, step width down by `0.75x` (floor `320px`) at quality `40`.
pub fn encode_frame_within_budget(
    frame: &RawRgbaFrame,
    max_bytes: usize,
) -> Result<EncodedJpegFrame, CoreError> {
    let budget = if max_bytes == 0 {
        MAX_SCREEN_FRAME_BYTES
    } else {
        max_bytes
    };
    let mut current = scale_rgba_to_max_width(frame, MAX_SCREEN_WIDTH);

    for &q in &JPEG_QUALITY_LADDER {
        let jpeg = encode_rgba_as_jpeg(&current, q)?;
        if jpeg.len() <= budget {
            return Ok(EncodedJpegFrame {
                jpeg,
                width: current.width,
                height: current.height,
                quality: q,
            });
        }
    }

    // Still over budget: step down width by 0.75x (floor 320px) at quality 40
    let mut last_jpeg = Vec::new();
    while current.width > MIN_SCREEN_WIDTH {
        let next_w = ((f64::from(current.width) * 0.75).floor() as u32).max(MIN_SCREEN_WIDTH);
        if next_w == current.width {
            break;
        }
        current = scale_rgba_to_max_width(&current, next_w);
        let jpeg = encode_rgba_as_jpeg(&current, 40)?;
        if jpeg.len() <= budget {
            return Ok(EncodedJpegFrame {
                jpeg,
                width: current.width,
                height: current.height,
                quality: 40,
            });
        }
        last_jpeg = jpeg;
    }

    // Final safety fallback at minimum width with lower quality so ceiling is never violated
    for q in [30u8, 20, 10] {
        let jpeg = encode_rgba_as_jpeg(&current, q)?;
        if jpeg.len() <= budget {
            return Ok(EncodedJpegFrame {
                jpeg,
                width: current.width,
                height: current.height,
                quality: q,
            });
        }
        last_jpeg = jpeg;
    }

    Err(CoreError::unavailable(
        "screen_frame_budget_exceeded",
        format!(
            "Failed to compress frame under {budget} bytes (smallest: {} bytes)",
            last_jpeg.len()
        ),
    ))
}

// ---------------------------------------------------------------------------
// Standard ITU-T T.81 Baseline DCT JPEG Encoder (YCbCr 4:4:4, Annex K tables)
// ---------------------------------------------------------------------------

const ZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

const STD_LUMA_Q: [u8; 64] = [
    16, 11, 10, 16, 24, 40, 51, 61, 12, 12, 14, 19, 26, 58, 60, 55, 14, 13, 16, 24, 40, 57, 69, 56,
    14, 17, 22, 29, 51, 87, 80, 62, 18, 22, 37, 56, 68, 109, 103, 77, 24, 35, 55, 64, 81, 104, 113,
    92, 49, 64, 78, 87, 103, 121, 120, 101, 72, 92, 95, 98, 112, 100, 103, 99,
];

const STD_CHROMA_Q: [u8; 64] = [
    17, 18, 24, 47, 99, 99, 99, 99, 18, 21, 26, 66, 99, 99, 99, 99, 24, 26, 56, 99, 99, 99, 99, 99,
    47, 66, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
];

const STD_DC_LUMA_BITS: [u8; 16] = [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0];
const STD_DC_LUMA_VALS: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];

const STD_DC_CHROMA_BITS: [u8; 16] = [0, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0];
const STD_DC_CHROMA_VALS: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];

const STD_AC_LUMA_BITS: [u8; 16] = [0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 125];
const STD_AC_LUMA_VALS: [u8; 162] = [
    0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07,
    0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08, 0x23, 0x42, 0xb1, 0xc1, 0x15, 0x52, 0xd1, 0xf0,
    0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x25, 0x26, 0x27, 0x28,
    0x29, 0x2a, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49,
    0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69,
    0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89,
    0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7,
    0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5,
    0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2,
    0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8,
    0xf9, 0xfa,
];

const STD_AC_CHROMA_BITS: [u8; 16] = [0, 2, 1, 2, 4, 4, 3, 4, 7, 5, 4, 4, 0, 1, 2, 119];
const STD_AC_CHROMA_VALS: [u8; 162] = [
    0x00, 0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71,
    0x13, 0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xa1, 0xb1, 0xc1, 0x09, 0x23, 0x33, 0x52, 0xf0,
    0x15, 0x62, 0x72, 0xd1, 0x0a, 0x16, 0x24, 0x34, 0xe1, 0x25, 0xf1, 0x17, 0x18, 0x19, 0x1a, 0x26,
    0x27, 0x28, 0x29, 0x2a, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48,
    0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68,
    0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87,
    0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5,
    0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3,
    0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda,
    0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8,
    0xf9, 0xfa,
];

fn scale_quant_table(base: &[u8; 64], quality: u8) -> [u8; 64] {
    let q = u32::from(quality.clamp(1, 100));
    let scale = if q < 50 { 5000 / q } else { 200 - q * 2 };
    let mut out = [1u8; 64];
    for i in 0..64 {
        let v = (u32::from(base[i]) * scale + 50) / 100;
        out[i] = v.clamp(1, 255) as u8;
    }
    out
}

fn build_huffman_lut(bits: &[u8; 16], vals: &[u8]) -> [(u16, u8); 256] {
    let mut lut = [(0u16, 0u8); 256];
    let mut code: u16 = 0;
    let mut idx = 0usize;
    for (len_minus_1, &count) in bits.iter().enumerate() {
        let len = (len_minus_1 + 1) as u8;
        for _ in 0..count {
            if idx < vals.len() {
                lut[vals[idx] as usize] = (code, len);
                idx += 1;
            }
            code = code.wrapping_add(1);
        }
        code <<= 1;
    }
    lut
}

struct BitWriter<'a> {
    out: &'a mut Vec<u8>,
    bit_buf: u32,
    bit_count: u8,
}

impl<'a> BitWriter<'a> {
    fn new(out: &'a mut Vec<u8>) -> Self {
        Self {
            out,
            bit_buf: 0,
            bit_count: 0,
        }
    }

    #[inline]
    fn write_bits(&mut self, bits: u16, len: u8) {
        if len == 0 {
            return;
        }
        self.bit_buf = (self.bit_buf << len) | u32::from(bits);
        self.bit_count += len;
        while self.bit_count >= 8 {
            self.bit_count -= 8;
            let byte = ((self.bit_buf >> self.bit_count) & 0xFF) as u8;
            self.out.push(byte);
            if byte == 0xFF {
                self.out.push(0x00); // JPEG byte stuffing
            }
        }
    }

    fn flush(&mut self) {
        if self.bit_count > 0 {
            let pad = 8 - self.bit_count;
            let mask = (1u16 << pad) - 1;
            self.write_bits(mask, pad);
        }
    }
}

#[inline]
fn encode_coeff_bits(val: i32) -> (u8, u16) {
    if val == 0 {
        return (0, 0);
    }
    let abs_v = val.unsigned_abs();
    let cat = (32 - abs_v.leading_zeros()) as u8;
    let bits = if val > 0 {
        val as u16
    } else {
        ((1i32 << cat) - 1 + val) as u16
    };
    (cat, bits)
}

/// Fast separable 2D 8x8 Type-II DCT using precomputed cosine table.
fn fdct_8x8(block: &[f32; 64], cos_lut: &[[f32; 8]; 8]) -> [f32; 64] {
    let mut tmp = [0.0f32; 64];
    for r in 0..8 {
        let row = r * 8;
        for u in 0..8 {
            let mut sum = 0.0f32;
            for x in 0..8 {
                sum += block[row + x] * cos_lut[u][x];
            }
            let cu = if u == 0 { 0.707_106_77 } else { 1.0 };
            tmp[row + u] = 0.5 * cu * sum;
        }
    }
    let mut out = [0.0f32; 64];
    for u in 0..8 {
        for v in 0..8 {
            let mut sum = 0.0f32;
            for y in 0..8 {
                sum += tmp[y * 8 + u] * cos_lut[v][y];
            }
            let cv = if v == 0 { 0.707_106_77 } else { 1.0 };
            out[v * 8 + u] = 0.5 * cv * sum;
        }
    }
    out
}

fn encode_block(
    bw: &mut BitWriter<'_>,
    block: &[f32; 64],
    cos_lut: &[[f32; 8]; 8],
    quant: &[u8; 64],
    prev_dc: &mut i32,
    dc_lut: &[(u16, u8); 256],
    ac_lut: &[(u16, u8); 256],
) {
    let dct = fdct_8x8(block, cos_lut);
    let mut zz = [0i32; 64];
    for i in 0..64 {
        let pos = ZIGZAG[i];
        zz[i] = (dct[pos] / f32::from(quant[pos])).round() as i32;
    }

    let dc_diff = zz[0] - *prev_dc;
    *prev_dc = zz[0];
    let (dc_cat, dc_bits) = encode_coeff_bits(dc_diff);
    let (h_code, h_len) = dc_lut[dc_cat as usize];
    bw.write_bits(h_code, h_len);
    bw.write_bits(dc_bits, dc_cat);

    let mut zero_run = 0u8;
    for &ac in &zz[1..] {
        if ac == 0 {
            zero_run += 1;
            continue;
        }
        while zero_run >= 16 {
            let (zrl_code, zrl_len) = ac_lut[0xF0];
            bw.write_bits(zrl_code, zrl_len);
            zero_run -= 16;
        }
        let (cat, bits) = encode_coeff_bits(ac);
        let sym = ((zero_run << 4) | cat) as usize;
        let (code, len) = ac_lut[sym];
        bw.write_bits(code, len);
        bw.write_bits(bits, cat);
        zero_run = 0;
    }
    if zero_run > 0 {
        let (eob_code, eob_len) = ac_lut[0x00];
        bw.write_bits(eob_code, eob_len);
    }
}

fn write_dqt(out: &mut Vec<u8>, id: u8, table: &[u8; 64]) {
    out.extend_from_slice(&[0xFF, 0xDB, 0x00, 67, id]);
    for &pos in &ZIGZAG {
        out.push(table[pos]);
    }
}

fn write_dht(out: &mut Vec<u8>, class_id: u8, bits: &[u8; 16], vals: &[u8]) {
    let len = (2 + 1 + 16 + vals.len()) as u16;
    out.extend_from_slice(&[0xFF, 0xC4]);
    out.extend_from_slice(&len.to_be_bytes());
    out.push(class_id);
    out.extend_from_slice(bits);
    out.extend_from_slice(vals);
}

fn encode_rgba_as_jpeg(frame: &RawRgbaFrame, quality: u8) -> Result<Vec<u8>, CoreError> {
    let w = u16::try_from(frame.width)
        .map_err(|_| CoreError::validation("invalid_frame_buffer", "Frame width exceeds u16"))?;
    let h = u16::try_from(frame.height)
        .map_err(|_| CoreError::validation("invalid_frame_buffer", "Frame height exceeds u16"))?;

    let luma_q = scale_quant_table(&STD_LUMA_Q, quality);
    let chroma_q = scale_quant_table(&STD_CHROMA_Q, quality);
    let dc_luma_lut = build_huffman_lut(&STD_DC_LUMA_BITS, &STD_DC_LUMA_VALS);
    let dc_chroma_lut = build_huffman_lut(&STD_DC_CHROMA_BITS, &STD_DC_CHROMA_VALS);
    let ac_luma_lut = build_huffman_lut(&STD_AC_LUMA_BITS, &STD_AC_LUMA_VALS);
    let ac_chroma_lut = build_huffman_lut(&STD_AC_CHROMA_BITS, &STD_AC_CHROMA_VALS);

    let mut cos_lut = [[0.0f32; 8]; 8];
    for (u, row) in cos_lut.iter_mut().enumerate() {
        for (x, cell) in row.iter_mut().enumerate() {
            *cell = (((2 * x + 1) as f32) * (u as f32) * std::f32::consts::PI / 16.0).cos();
        }
    }

    let mut out = Vec::with_capacity((frame.width as usize * frame.height as usize) / 8 + 1024);
    // SOI
    out.extend_from_slice(&[0xFF, 0xD8]);
    // APP0 JFIF
    out.extend_from_slice(&[
        0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0x00, 0x01, 0x01, 0x00, 0x00, 0x01, 0x00,
        0x01, 0x00, 0x00,
    ]);
    // DQT
    write_dqt(&mut out, 0, &luma_q);
    write_dqt(&mut out, 1, &chroma_q);
    // SOF0 (Baseline DCT, 8-bit, 3 components YCbCr 4:4:4)
    out.extend_from_slice(&[0xFF, 0xC0, 0x00, 17, 8]);
    out.extend_from_slice(&h.to_be_bytes());
    out.extend_from_slice(&w.to_be_bytes());
    out.extend_from_slice(&[
        3, // components
        1, 0x11, 0, // Y: 1x1, Q0
        2, 0x11, 1, // Cb: 1x1, Q1
        3, 0x11, 1, // Cr: 1x1, Q1
    ]);
    // DHT
    write_dht(&mut out, 0x00, &STD_DC_LUMA_BITS, &STD_DC_LUMA_VALS);
    write_dht(&mut out, 0x10, &STD_AC_LUMA_BITS, &STD_AC_LUMA_VALS);
    write_dht(&mut out, 0x01, &STD_DC_CHROMA_BITS, &STD_DC_CHROMA_VALS);
    write_dht(&mut out, 0x11, &STD_AC_CHROMA_BITS, &STD_AC_CHROMA_VALS);
    // SOS
    out.extend_from_slice(&[0xFF, 0xDA, 0x00, 12, 3, 1, 0x00, 2, 0x11, 3, 0x11, 0, 63, 0]);

    let mut bw = BitWriter::new(&mut out);
    let mut prev_y = 0i32;
    let mut prev_cb = 0i32;
    let mut prev_cr = 0i32;

    let fw = frame.width as usize;
    let fh = frame.height as usize;
    let mut y_blk = [0.0f32; 64];
    let mut cb_blk = [0.0f32; 64];
    let mut cr_blk = [0.0f32; 64];

    for by in (0..fh).step_by(8) {
        for bx in (0..fw).step_by(8) {
            for dy in 0..8 {
                let sy = (by + dy).min(fh - 1);
                let row_off = sy * fw;
                for dx in 0..8 {
                    let sx = (bx + dx).min(fw - 1);
                    let off = (row_off + sx) * 4;
                    let r = f32::from(frame.rgba[off]);
                    let g = f32::from(frame.rgba[off + 1]);
                    let b = f32::from(frame.rgba[off + 2]);
                    let idx = dy * 8 + dx;
                    y_blk[idx] = 0.299 * r + 0.587 * g + 0.114 * b - 128.0;
                    cb_blk[idx] = -0.168736 * r - 0.331264 * g + 0.5 * b;
                    cr_blk[idx] = 0.5 * r - 0.418688 * g - 0.081312 * b;
                }
            }
            encode_block(
                &mut bw,
                &y_blk,
                &cos_lut,
                &luma_q,
                &mut prev_y,
                &dc_luma_lut,
                &ac_luma_lut,
            );
            encode_block(
                &mut bw,
                &cb_blk,
                &cos_lut,
                &chroma_q,
                &mut prev_cb,
                &dc_chroma_lut,
                &ac_chroma_lut,
            );
            encode_block(
                &mut bw,
                &cr_blk,
                &cos_lut,
                &chroma_q,
                &mut prev_cr,
                &dc_chroma_lut,
                &ac_chroma_lut,
            );
        }
    }
    bw.flush();
    // EOI
    out.extend_from_slice(&[0xFF, 0xD9]);
    Ok(out)
}
