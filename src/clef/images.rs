// SPDX-License-Identifier: Apache-2.0
// SPDX-FileCopyrightText: Copyright © 2026 clouatre-labs

//! Judge image loading: magic-byte sniffing and data-URL encoding in
//! `--image` order (SPEC §5).

use std::path::PathBuf;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;

use super::{Outcome, invalid};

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

/// Read, sniff and encode images as data URLs, in `--image` order.
pub fn load_images(paths: &[PathBuf]) -> Result<Vec<String>, Outcome> {
    paths
        .iter()
        .map(|path| {
            let bytes = std::fs::read(path).map_err(|e| {
                invalid(
                    format!("cannot read image {}: {e}", path.display()),
                    "pass an existing local PNG, JPEG or WebP file with --image <path>",
                )
            })?;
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
