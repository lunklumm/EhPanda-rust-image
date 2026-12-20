use serde::{Deserialize, Serialize};

use crate::error::ImageError;

/// Bytes of the head/tail kept in memory while streaming for the lightweight
/// validation pass.  Full decoding is deliberately deferred to display time.
pub const PROBE_HEAD_LEN: usize = 64 * 1024;
pub const PROBE_TAIL_LEN: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImageFormat {
    Jpeg,
    Png,
    Gif,
    WebP,
    Avif,
    Bmp,
}

impl ImageFormat {
    pub fn extension(self) -> &'static str {
        match self {
            ImageFormat::Jpeg => "jpg",
            ImageFormat::Png => "png",
            ImageFormat::Gif => "gif",
            ImageFormat::WebP => "webp",
            ImageFormat::Avif => "avif",
            ImageFormat::Bmp => "bmp",
        }
    }

    pub fn mime(self) -> &'static str {
        match self {
            ImageFormat::Jpeg => "image/jpeg",
            ImageFormat::Png => "image/png",
            ImageFormat::Gif => "image/gif",
            ImageFormat::WebP => "image/webp",
            ImageFormat::Avif => "image/avif",
            ImageFormat::Bmp => "image/bmp",
        }
    }

    /// Whether the `image` crate build can decode this format.
    pub fn decodable(self) -> bool {
        !matches!(self, ImageFormat::Avif)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageProbe {
    pub format: ImageFormat,
    pub width: u32,
    pub height: u32,
    pub animated: bool,
    pub frames: Option<u32>,
}

/// Lightweight validation entry point used by the download pipeline after the
/// stream has been written to a `.part` file.  `head` is the first 64 KiB,
/// `tail` the last 64 bytes, `total_len` the received size.
pub fn probe(
    head: &[u8],
    tail: &[u8],
    total_len: u64,
    expected_len: Option<u64>,
) -> Result<ImageProbe, ImageError> {
    if total_len == 0 {
        return Err(ImageError::InvalidImage("empty response".into()));
    }
    if looks_like_html(head) {
        return Err(ImageError::InvalidImage(
            "HTML response instead of image".into(),
        ));
    }
    let format = sniff_format(head)
        .ok_or_else(|| ImageError::InvalidImage("unrecognized image magic".into()))?;

    if let Some(expected) = expected_len {
        if expected != total_len {
            return Err(ImageError::ImageTruncated(format!(
                "Content-Length {expected} but received {total_len}"
            )));
        }
    }

    let (width, height, animated, frames) = match format {
        ImageFormat::Jpeg => {
            let (w, h) = jpeg_dimensions(head)?;
            (w, h, false, Some(1))
        }
        ImageFormat::Png => {
            let (w, h) = png_dimensions(head)?;
            let (animated, frames) = png_animation(head);
            (w, h, animated, frames)
        }
        ImageFormat::Gif => {
            if head.len() < 13 {
                return Err(ImageError::InvalidImage("GIF header truncated".into()));
            }
            let w = u16::from_le_bytes([head[6], head[7]]) as u32;
            let h = u16::from_le_bytes([head[8], head[9]]) as u32;
            let (frames, complete) = scan_gif(head);
            if frames == 0 && !complete {
                // A valid GIF must contain at least one image descriptor in the
                // first 64 KiB; otherwise the file is malformed or not an image.
                return Err(ImageError::InvalidImage(
                    "GIF has no image descriptor in header window".into(),
                ));
            }
            (w, h, frames > 1, Some(frames.max(1)))
        }
        ImageFormat::WebP => {
            let (w, h, animated, frame_count) = webp_info(head)?;
            let frames = if animated {
                if frame_count > 0 {
                    Some(frame_count)
                } else {
                    None
                }
            } else {
                Some(1)
            };
            (w, h, animated, frames)
        }
        ImageFormat::Avif => {
            let (w, h) = avif_dimensions(head)?;
            let animated = head.windows(4).take(64).any(|w| w == b"avis");
            (w, h, animated, None)
        }
        ImageFormat::Bmp => {
            if head.len() < 26 {
                return Err(ImageError::InvalidImage("BMP header truncated".into()));
            }
            let w = i32::from_le_bytes([head[18], head[19], head[20], head[21]]).unsigned_abs();
            let h = i32::from_le_bytes([head[22], head[23], head[24], head[25]]).unsigned_abs();
            (w, h, false, Some(1))
        }
    };

    if width == 0 || height == 0 {
        return Err(ImageError::InvalidImage("zero image dimension".into()));
    }

    // Completeness markers for formats that carry an explicit trailer/size.
    match format {
        ImageFormat::Jpeg => {
            if !jpeg_has_eoi(tail) {
                return Err(ImageError::ImageTruncated("JPEG EOI marker missing".into()));
            }
        }
        ImageFormat::Png => {
            if !png_has_iend(tail) {
                return Err(ImageError::ImageTruncated("PNG IEND missing".into()));
            }
        }
        ImageFormat::Gif => {
            if !gif_has_trailer(tail) {
                return Err(ImageError::ImageTruncated("GIF trailer missing".into()));
            }
        }
        ImageFormat::WebP => {
            if head.len() < 8 {
                return Err(ImageError::InvalidImage(
                    "WebP RIFF header truncated".into(),
                ));
            }
            let riff_size = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as u64;
            if riff_size + 8 != total_len {
                return Err(ImageError::ImageTruncated(format!(
                    "WebP RIFF size {} but received {}",
                    riff_size + 8,
                    total_len
                )));
            }
        }
        ImageFormat::Bmp => {
            if head.len() >= 6 {
                let declared = u32::from_le_bytes([head[2], head[3], head[4], head[5]]) as u64;
                if declared != 0 && declared != total_len {
                    return Err(ImageError::ImageTruncated(format!(
                        "BMP declared size {declared} but received {total_len}"
                    )));
                }
            }
        }
        ImageFormat::Avif => {}
    }

    Ok(ImageProbe {
        format,
        width,
        height,
        animated,
        frames,
    })
}

pub(crate) fn looks_like_html(head: &[u8]) -> bool {
    let sample = String::from_utf8_lossy(&head[..head.len().min(1024)]);
    let trimmed = sample.trim_start();
    trimmed.starts_with('<')
        || sample.contains("<html")
        || sample.contains("<!DOCTYPE html")
        || sample.contains("<!doctype html")
}

pub(crate) fn sniff_format(head: &[u8]) -> Option<ImageFormat> {
    if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some(ImageFormat::Jpeg);
    }
    if head.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Some(ImageFormat::Png);
    }
    if head.starts_with(b"GIF87a") || head.starts_with(b"GIF89a") {
        return Some(ImageFormat::Gif);
    }
    if head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        return Some(ImageFormat::WebP);
    }
    if head.len() >= 12
        && &head[4..8] == b"ftyp"
        && (&head[8..12] == b"avif" || &head[8..12] == b"avis")
    {
        return Some(ImageFormat::Avif);
    }
    if head.starts_with(b"BM") {
        return Some(ImageFormat::Bmp);
    }
    None
}

fn png_dimensions(head: &[u8]) -> Result<(u32, u32), ImageError> {
    if head.len() < 24 {
        return Err(ImageError::InvalidImage("PNG header truncated".into()));
    }
    if &head[12..16] != b"IHDR" {
        return Err(ImageError::InvalidImage("PNG IHDR missing".into()));
    }
    let w = u32::from_be_bytes([head[16], head[17], head[18], head[19]]);
    let h = u32::from_be_bytes([head[20], head[21], head[22], head[23]]);
    Ok((w, h))
}

fn png_animation(head: &[u8]) -> (bool, Option<u32>) {
    let mut pos = 8usize;
    let mut animated = false;
    let mut frames = Some(1u32);
    while pos + 8 <= head.len() {
        let len =
            u32::from_be_bytes([head[pos], head[pos + 1], head[pos + 2], head[pos + 3]]) as usize;
        let ctype = &head[pos + 4..pos + 8];
        if pos + 12 + len > head.len() {
            break;
        }
        if ctype == b"acTL" && len >= 8 {
            let num_frames =
                u32::from_be_bytes([head[pos + 8], head[pos + 9], head[pos + 10], head[pos + 11]]);
            animated = true;
            frames = Some(num_frames);
        }
        pos += 12 + len;
        if ctype == b"IEND" {
            break;
        }
    }
    (animated, frames)
}

fn jpeg_dimensions(head: &[u8]) -> Result<(u32, u32), ImageError> {
    let mut pos = 2usize;
    while pos + 4 <= head.len() {
        if head[pos] != 0xFF {
            pos += 1;
            continue;
        }
        let marker = head[pos + 1];
        // Stuffed byte or standalone marker.
        if marker == 0xFF {
            pos += 1;
            continue;
        }
        if marker == 0xD8 || marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
            pos += 2;
            continue;
        }
        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        let len = u16::from_be_bytes([head[pos + 2], head[pos + 3]]) as usize;
        if len < 2 {
            break;
        }
        let is_sof = matches!(
            marker,
            0xC0 | 0xC1
                | 0xC2
                | 0xC3
                | 0xC5
                | 0xC6
                | 0xC7
                | 0xC9
                | 0xCA
                | 0xCB
                | 0xCD
                | 0xCE
                | 0xCF
        );
        if is_sof {
            if pos + 9 > head.len() {
                break;
            }
            let h = u16::from_be_bytes([head[pos + 5], head[pos + 6]]) as u32;
            let w = u16::from_be_bytes([head[pos + 7], head[pos + 8]]) as u32;
            return Ok((w, h));
        }
        pos += 2 + len;
    }
    Err(ImageError::InvalidImage("JPEG SOF marker missing".into()))
}

fn jpeg_has_eoi(tail: &[u8]) -> bool {
    let mut end = tail.len();
    while end > 0 && (tail[end - 1] == 0 || tail[end - 1].is_ascii_whitespace()) {
        end -= 1;
    }
    end >= 2 && tail[end - 2] == 0xFF && tail[end - 1] == 0xD9
}

fn png_has_iend(tail: &[u8]) -> bool {
    if tail.len() < 12 {
        return false;
    }
    let n = tail.len();
    &tail[n - 8..n - 4] == b"IEND" && tail[n - 4..] == [0xAE, 0x42, 0x60, 0x82]
}

fn gif_has_trailer(tail: &[u8]) -> bool {
    let mut end = tail.len();
    while end > 0 && tail[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    end > 0 && tail[end - 1] == 0x3B
}

/// Scans the GIF blocks available in `data`, counting image descriptors.
/// Returns `(frames, reached_trailer)`.
fn scan_gif(data: &[u8]) -> (u32, bool) {
    if data.len() < 13 {
        return (0, false);
    }
    let packed = data[10];
    let mut pos = 13usize;
    if packed & 0x80 != 0 {
        let size = 3 * (1usize << ((packed & 0x07) + 1));
        pos += size;
    }
    let mut frames = 0u32;
    while pos < data.len() {
        match data[pos] {
            0x3B => return (frames, true),
            0x21 => {
                if pos + 2 > data.len() {
                    return (frames, false);
                }
                pos += 2;
                loop {
                    if pos >= data.len() {
                        return (frames, false);
                    }
                    let n = data[pos] as usize;
                    pos += 1;
                    if n == 0 {
                        break;
                    }
                    if pos + n > data.len() {
                        return (frames, false);
                    }
                    pos += n;
                }
            }
            0x2C => {
                if pos + 10 > data.len() {
                    return (frames, false);
                }
                let packed2 = data[pos + 9];
                pos += 10;
                if packed2 & 0x80 != 0 {
                    let size = 3 * (1usize << ((packed2 & 0x07) + 1));
                    pos += size;
                }
                if pos >= data.len() {
                    return (frames, false);
                }
                pos += 1; // LZW minimum code size
                frames += 1;
                loop {
                    if pos >= data.len() {
                        return (frames, false);
                    }
                    let n = data[pos] as usize;
                    pos += 1;
                    if n == 0 {
                        break;
                    }
                    if pos + n > data.len() {
                        return (frames, false);
                    }
                    pos += n;
                }
            }
            _ => return (frames, false),
        }
    }
    (frames, false)
}

fn read_u24_le(bytes: &[u8]) -> u32 {
    bytes[0] as u32 | ((bytes[1] as u32) << 8) | ((bytes[2] as u32) << 16)
}

/// Returns `(width, height, animated, anmf_chunks_in_head)`.
fn webp_info(head: &[u8]) -> Result<(u32, u32, bool, u32), ImageError> {
    if head.len() < 20 {
        return Err(ImageError::InvalidImage("WebP header truncated".into()));
    }
    let mut width = 0u32;
    let mut height = 0u32;
    let mut animated = false;
    let mut anmf_count = 0u32;
    let mut pos = 12usize;
    let mut first = true;
    while pos + 8 <= head.len() {
        let fourcc = &head[pos..pos + 4];
        let len = u32::from_le_bytes([head[pos + 4], head[pos + 5], head[pos + 6], head[pos + 7]])
            as usize;
        if first {
            first = false;
            match fourcc {
                b"VP8X" => {
                    if pos + 30 > head.len() {
                        return Err(ImageError::InvalidImage("WebP VP8X truncated".into()));
                    }
                    let flags = head[pos + 8];
                    animated = flags & 0x02 != 0;
                    width = read_u24_le(&head[pos + 12..pos + 15]) + 1;
                    height = read_u24_le(&head[pos + 15..pos + 18]) + 1;
                }
                b"VP8 " => {
                    if pos + 18 > head.len() {
                        return Err(ImageError::InvalidImage("WebP VP8 truncated".into()));
                    }
                    width = u16::from_le_bytes([head[pos + 14], head[pos + 15]]) as u32 & 0x3FFF;
                    height = u16::from_le_bytes([head[pos + 16], head[pos + 17]]) as u32 & 0x3FFF;
                }
                b"VP8L" => {
                    if pos + 13 > head.len() {
                        return Err(ImageError::InvalidImage("WebP VP8L truncated".into()));
                    }
                    let bits = u32::from_le_bytes([
                        head[pos + 9],
                        head[pos + 10],
                        head[pos + 11],
                        head[pos + 12],
                    ]);
                    width = (bits & 0x3FFF) + 1;
                    height = ((bits >> 14) & 0x3FFF) + 1;
                }
                _ => {}
            }
        }
        if fourcc == b"ANIM" {
            animated = true;
        }
        if fourcc == b"ANMF" {
            animated = true;
            anmf_count += 1;
        }
        let next = pos + 8 + len + (len & 1);
        if next <= pos || next > head.len() {
            break;
        }
        pos = next;
    }
    if width == 0 || height == 0 {
        return Ok((width, height, animated, anmf_count));
    }
    Ok((width, height, animated, anmf_count))
}

fn avif_dimensions(head: &[u8]) -> Result<(u32, u32), ImageError> {
    if let Some(pos) = head.windows(4).position(|w| w == b"ispe") {
        if pos + 16 <= head.len() {
            let w =
                u32::from_be_bytes([head[pos + 8], head[pos + 9], head[pos + 10], head[pos + 11]]);
            let h = u32::from_be_bytes([
                head[pos + 12],
                head[pos + 13],
                head[pos + 14],
                head[pos + 15],
            ]);
            if w > 0 && h > 0 {
                return Ok((w, h));
            }
        }
    }
    Err(ImageError::InvalidImage("AVIF ispe missing".into()))
}

/// A decoded first frame.  Full decoding happens only here and only when the
/// page is actually displayed.
#[derive(Debug, Clone)]
pub struct DecodedImage {
    pub format: ImageFormat,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub animated: bool,
    pub frames: Option<u32>,
}

impl DecodedImage {
    /// Memory-cache cost in bytes.
    pub fn byte_len(&self) -> u64 {
        self.rgba.len() as u64
    }
}

/// Decodes the first frame of `bytes` with the `image` crate.  Caller should
/// run this in `spawn_blocking`; the function itself is synchronous.
pub fn decode_bytes(bytes: &[u8]) -> Result<DecodedImage, ImageError> {
    if bytes.is_empty() {
        return Err(ImageError::InvalidImage("empty image bytes".into()));
    }
    let head_len = bytes.len().min(PROBE_HEAD_LEN);
    let tail_start = bytes.len().saturating_sub(PROBE_TAIL_LEN);
    let probe_result = probe(
        &bytes[..head_len],
        &bytes[tail_start..],
        bytes.len() as u64,
        None,
    )?;
    let image = image::load_from_memory(bytes).map_err(map_decode_error)?;
    let rgba = image.to_rgba8();
    let (width, height) = rgba.dimensions();
    Ok(DecodedImage {
        format: probe_result.format,
        width,
        height,
        rgba: rgba.into_raw(),
        animated: probe_result.animated,
        frames: probe_result.frames,
    })
}

fn map_decode_error(error: image::ImageError) -> ImageError {
    match error {
        image::ImageError::IoError(io) if io.kind() == std::io::ErrorKind::UnexpectedEof => {
            ImageError::ImageTruncated(io.to_string())
        }
        other => ImageError::ImageDecodeFailed(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_html_response() {
        let html = b"<!DOCTYPE html><html><body>error</body></html>";
        let err = probe(html, html, html.len() as u64, None).unwrap_err();
        assert!(matches!(err, ImageError::InvalidImage(_)));
    }

    #[test]
    fn jpeg_requires_eoi() {
        // Minimal SOF0 JPEG header (not decodable, but header-valid).
        let mut head = vec![0xFF, 0xD8];
        head.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x11, 0x08, 0x00, 0x10, 0x00, 0x20]);
        head.extend_from_slice(&[0x03, 0x01, 0x11, 0x00, 0x02, 0x11, 0x01, 0x03, 0x11, 0x01]);
        let ok = probe(&head, &[0xFF, 0xD9], head.len() as u64 + 2, None).unwrap();
        assert_eq!(ok.format, ImageFormat::Jpeg);
        assert_eq!((ok.width, ok.height), (32, 16));
        let err = probe(&head, &[0x00, 0x00], head.len() as u64, None).unwrap_err();
        assert!(matches!(err, ImageError::ImageTruncated(_)));
    }
}
