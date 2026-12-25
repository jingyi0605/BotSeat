//! Local pure-Rust QR code PNG encoder (`Spec 010.5`).
//!
//! Renders pairing QR challenges completely locally into compact 1-bit grayscale PNG data URLs
//! (`data:image/png;base64,...`, strictly ≤ 70,000 bytes). Never sends pairing material to any
//! external service.

use std::io::Write;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use botseat_core::CoreError;
use flate2::Compression;
use flate2::write::ZlibEncoder;
use qrcode::{Color, EcLevel, QrCode};

const MAX_QR_DATA_URL_LEN: usize = 70_000;

/// Encode `payload` as a local PNG image buffer.
pub fn pairing_png_bytes(payload: &str) -> Result<Vec<u8>, CoreError> {
    let qr = QrCode::with_error_correction_level(payload.as_bytes(), EcLevel::L).map_err(|e| {
        CoreError::validation(
            "qr_encode_failed",
            format!("Failed encoding WhatsApp pairing QR: {e}"),
        )
    })?;
    let modules = qr.width();
    let quiet = 4usize;
    let total_modules = modules + quiet * 2;
    let scale = 6usize;
    let width = total_modules * scale;
    let height = width;

    // 1-bit grayscale PNG (`bit_depth = 1, color_type = 0`): white = 1, black = 0
    let row_bytes = width.div_ceil(8);
    let mut raw = Vec::with_capacity(height * (1 + row_bytes));

    for mod_y in 0..total_modules {
        let mut row = vec![0xFFu8; row_bytes];
        if mod_y >= quiet && mod_y < quiet + modules {
            let qr_y = mod_y - quiet;
            for mod_x in 0..total_modules {
                if mod_x >= quiet && mod_x < quiet + modules {
                    let qr_x = mod_x - quiet;
                    if qr[(qr_x, qr_y)] == Color::Dark {
                        let px_start = mod_x * scale;
                        for px in px_start..(px_start + scale) {
                            let byte_idx = px / 8;
                            let bit = 7 - (px % 8);
                            row[byte_idx] &= !(1u8 << bit);
                        }
                    }
                }
            }
        }
        for _ in 0..scale {
            raw.push(0u8); // PNG filter type 0 (None)
            raw.extend_from_slice(&row);
        }
    }

    let mut zlib = ZlibEncoder::new(Vec::new(), Compression::best());
    zlib.write_all(&raw)
        .map_err(|e| CoreError::unavailable("qr_encode_failed", e.to_string()))?;
    let compressed = zlib
        .finish()
        .map_err(|e| CoreError::unavailable("qr_encode_failed", e.to_string()))?;

    let mut png = Vec::with_capacity(compressed.len() + 64);
    png.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]); // PNG signature

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&(width as u32).to_be_bytes());
    ihdr.extend_from_slice(&(height as u32).to_be_bytes());
    ihdr.push(1); // bit depth: 1
    ihdr.push(0); // color type: grayscale
    ihdr.push(0); // compression
    ihdr.push(0); // filter
    ihdr.push(0); // interlace
    write_png_chunk(&mut png, b"IHDR", &ihdr);
    write_png_chunk(&mut png, b"IDAT", &compressed);
    write_png_chunk(&mut png, b"IEND", &[]);
    Ok(png)
}

/// Encode `payload` as a bounded `data:image/png;base64,...` URL accepted by `DeviceLinkBlock.tsx`.
pub fn pairing_png_data_url(payload: &str) -> Result<String, CoreError> {
    let png = pairing_png_bytes(payload)?;
    let url = format!("data:image/png;base64,{}", STANDARD.encode(&png));
    if url.len() > MAX_QR_DATA_URL_LEN {
        return Err(CoreError::validation(
            "qr_too_large",
            "Rendered WhatsApp QR PNG exceeded 70 KB limit",
        ));
    }
    Ok(url)
}

fn write_png_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(data);
    let crc = crc32(chunk_type, data);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn crc32(chunk_type: &[u8; 4], data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in chunk_type.iter().chain(data.iter()) {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_valid_compact_png_data_url() {
        let sample = "2@abcdef0123456789,base64key==,identity==,advsecret==,1";
        let url = pairing_png_data_url(sample).unwrap();
        assert!(url.starts_with("data:image/png;base64,"));
        assert!(url.len() < 10_000);
        let decoded = STANDARD
            .decode(url.trim_start_matches("data:image/png;base64,"))
            .unwrap();
        assert_eq!(&decoded[..8], &[137, 80, 78, 71, 13, 10, 26, 10]);
    }
}
