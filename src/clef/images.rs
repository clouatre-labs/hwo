// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! Judge image loading: size checks, magic-byte sniffing and data-URL
//! encoding in `--image` order (SPEC §5).

use std::path::{Path, PathBuf};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;

use super::{Outcome, invalid};

const MIB: u64 = 1024 * 1024;

/// Per-model limits: (max images, per-image bytes, total decoded bytes).
fn image_limits(model: &str) -> (usize, Option<u64>, u64) {
    match model {
        "clef-2" => (32, None, 16 * MIB),
        _ => (4, Some(4 * MIB), 8 * MIB),
    }
}

fn sniff_mime(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, ..] => Some("image/png"),
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [b'R', b'I', b'F', b'F', _, _, _, _, rest @ ..] if rest.starts_with(b"WEBP") => {
            Some("image/webp")
        }
        _ => None,
    }
}

/// Check image file sizes against the model's limits.
fn check_image_sizes(model: &str, sizes: &[u64]) -> Result<(), Outcome> {
    let ((max, per_image, total), n) = (image_limits(model), sizes.len());
    if n > max {
        return Err(invalid(
            format!("{model} accepts at most {max} images per request; got {n}"),
            "pass fewer --image files or split the question into several judge calls",
        ));
    }
    if let Some(limit) = per_image
        && let Some((i, size)) = sizes.iter().enumerate().find(|(_, s)| **s > limit)
    {
        return Err(invalid(
            format!(
                "image {} is {size} bytes; {model} allows {} MiB per image",
                i + 1,
                limit / MIB
            ),
            "downscale or recompress the image, or pass --model clef-2 (or set HWO_MODEL=clef-2)",
        ));
    }
    let sum: u64 = sizes.iter().sum();
    if sum > total {
        return Err(invalid(
            format!(
                "images total {sum} bytes; {model} allows {} MiB in total",
                total / MIB
            ),
            "use smaller images or split them across several judge calls",
        ));
    }
    Ok(())
}

/// Size-check, sniff and encode images as data URLs, in `--image` order.
/// Deliberately no image dimension parsing (the 16 MP check): hwo is a local CLI with user-authored files.
pub fn load_images(paths: &[PathBuf], model: &str) -> Result<Vec<String>, Outcome> {
    let unreadable = |path: &Path, e: std::io::Error| {
        invalid(
            format!("cannot read image {}: {e}", path.display()),
            "pass an existing local PNG, JPEG or WebP file with --image <path>",
        )
    };
    let sizes = (paths.iter())
        .map(|p| Ok(std::fs::metadata(p).map_err(|e| unreadable(p, e))?.len()))
        .collect::<Result<Vec<_>, Outcome>>()?;
    check_image_sizes(model, &sizes)?;
    paths
        .iter()
        .map(|path| {
            let bytes = std::fs::read(path).map_err(|e| unreadable(path, e))?;
            let mime = sniff_mime(&bytes).ok_or_else(|| {
                invalid(
                    format!("{} is not a PNG, JPEG or WebP file", path.display()),
                    "convert the image to PNG, JPEG or WebP",
                )
            })?;
            Ok(format!("data:{mime};base64,{}", STANDARD.encode(&bytes)))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_limits_hold_per_model() {
        // Arrange
        let five_small = [1u64; 5];
        let one_large = [5 * MIB];

        // Act / Assert
        assert!(check_image_sizes("clef", &five_small).is_err());
        assert!(check_image_sizes("clef-2", &five_small).is_ok());
        assert!(check_image_sizes("clef-flash", &one_large).is_err());
        assert!(check_image_sizes("clef-2", &one_large).is_ok());
        assert!(check_image_sizes("clef-2", &[33u64; 1].repeat(33)).is_err());
        assert!(check_image_sizes("clef-2", &[9 * MIB, 8 * MIB]).is_err());
    }

    #[test]
    fn sniff_mime_accepts_png_jpeg_webp_only() {
        // Arrange
        let png = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0];
        let webp = *b"RIFF\0\0\0\0WEBPVP8 ";

        // Act / Assert
        assert_eq!(sniff_mime(&png), Some("image/png"));
        assert_eq!(sniff_mime(&[0xff, 0xd8, 0xff, 0xe0]), Some("image/jpeg"));
        assert_eq!(sniff_mime(&webp), Some("image/webp"));
        assert_eq!(sniff_mime(b"GIF89a"), None);
    }
}
