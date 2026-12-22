//! Streaming input-image reader enforcing `FP-064` security bounds BEFORE any upstream request:
//! - Count: `1..=16` images
//! - Single image: `<= 20 MiB` (aborted mid-stream, never unbounded RAM buffering)
//! - Cumulative total: `<= 50 MiB` (aborted mid-stream)
//! - Magic bytes: strictly PNG / JPEG / WEBP
//! - Path confinement: canonical `realpath` must reside under allowed workspace / bot upload / avatar roots
//! - Source files opened strictly read-only.

use std::path::PathBuf;

use botseat_core::image_generation::{
    IMAGE_GENERATION_MAX_BYTES, IMAGE_GENERATION_MAX_INPUTS,
    IMAGE_GENERATION_MAX_TOTAL_INPUT_BYTES, ImageMagicFormat, detect_image_magic,
};
use tokio::fs::File;
use tokio::io::AsyncReadExt;

const STREAM_CHUNK_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone)]
pub struct ValidatedInputImage {
    pub canonical_path: PathBuf,
    pub file_name: String,
    pub format: ImageMagicFormat,
    pub bytes: Vec<u8>,
}

/// Stream-read and validate input reference images for `GenerateImage` editing.
pub async fn read_validated_input_images(
    input_paths: &[PathBuf],
    allowed_roots: &[PathBuf],
) -> Result<Vec<ValidatedInputImage>, String> {
    if input_paths.is_empty() {
        return Ok(Vec::new());
    }
    if input_paths.len() > IMAGE_GENERATION_MAX_INPUTS {
        return Err(format!(
            "Too many input images ({}); maximum allowed is {IMAGE_GENERATION_MAX_INPUTS}",
            input_paths.len()
        ));
    }

    let canonical_roots: Vec<PathBuf> = allowed_roots
        .iter()
        .filter_map(|r| std::fs::canonicalize(r).ok())
        .collect();
    if canonical_roots.is_empty() {
        return Err("No valid allowed root directories configured for input images".to_owned());
    }

    let mut total_bytes: usize = 0;
    let mut out = Vec::with_capacity(input_paths.len());

    for raw_path in input_paths {
        let canonical = std::fs::canonicalize(raw_path).map_err(|e| {
            format!(
                "Input image path '{}' cannot be resolved: {e}",
                raw_path.display()
            )
        })?;

        if !canonical_roots
            .iter()
            .any(|root| canonical.starts_with(root))
        {
            return Err(format!(
                "Input image path '{}' escapes allowed workspace/upload/avatar directories",
                raw_path.display()
            ));
        }

        let meta = tokio::fs::metadata(&canonical)
            .await
            .map_err(|e| format!("Failed reading metadata for '{}': {e}", raw_path.display()))?;
        if !meta.is_file() {
            return Err(format!(
                "Input image path '{}' is not a regular file",
                raw_path.display()
            ));
        }

        // Stream-read in 64 KiB chunks so oversized files abort immediately without unbounded allocation
        let mut file = File::open(&canonical)
            .await
            .map_err(|e| format!("Failed opening input image '{}': {e}", raw_path.display()))?;
        let mut data = Vec::new();
        let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
        let mut detected_format: Option<ImageMagicFormat> = None;

        loop {
            let n = file
                .read(&mut buf)
                .await
                .map_err(|e| format!("Failed reading input image '{}': {e}", raw_path.display()))?;
            if n == 0 {
                break;
            }
            if data.len().saturating_add(n) > IMAGE_GENERATION_MAX_BYTES {
                return Err(format!(
                    "Input image '{}' exceeds 20 MiB single-image limit",
                    raw_path.display()
                ));
            }
            total_bytes = total_bytes.saturating_add(n);
            if total_bytes > IMAGE_GENERATION_MAX_TOTAL_INPUT_BYTES {
                return Err("Total input images size exceeds 50 MiB cumulative limit".to_owned());
            }
            data.extend_from_slice(&buf[..n]);

            // Validate magic bytes as soon as the first 12 bytes are available
            if detected_format.is_none() && data.len() >= 12 {
                detected_format = detect_image_magic(&data);
                if detected_format.is_none() {
                    return Err(format!(
                        "Input image '{}' is not a valid PNG, JPEG, or WEBP file (magic check failed)",
                        raw_path.display()
                    ));
                }
            }
        }

        let format = detected_format
            .or_else(|| detect_image_magic(&data))
            .ok_or_else(|| {
                format!(
                    "Input image '{}' is not a valid PNG, JPEG, or WEBP file (magic check failed)",
                    raw_path.display()
                )
            })?;

        let file_name = canonical
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("input.png")
            .to_owned();

        out.push(ValidatedInputImage {
            canonical_path: canonical,
            file_name,
            format,
            bytes: data,
        });
    }

    Ok(out)
}
