use std::time::Duration;

use ehpanda_image::cache::{content_hash, CacheConfig, DiskCache, MemoryDecodeCache, PageCacheKey};
use ehpanda_image::validate::{decode_bytes, probe, ImageFormat, PROBE_HEAD_LEN, PROBE_TAIL_LEN};
use ehpanda_image::ImageError;
use image::{DynamicImage, Rgba, RgbaImage};

fn raster(width: u32, height: u32) -> DynamicImage {
    let image = RgbaImage::from_fn(width, height, |x, y| {
        Rgba([(x * 7) as u8, (y * 13) as u8, 128, 255])
    });
    DynamicImage::ImageRgba8(image)
}

fn encode(image: &DynamicImage, format: image::ImageFormat) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut cursor = std::io::Cursor::new(&mut bytes);
    image.write_to(&mut cursor, format).expect("encode image");
    bytes
}

fn png_bytes(width: u32, height: u32) -> Vec<u8> {
    encode(&raster(width, height), image::ImageFormat::Png)
}

fn jpeg_bytes(width: u32, height: u32) -> Vec<u8> {
    encode(&raster(width, height), image::ImageFormat::Jpeg)
}

fn probe_full(
    bytes: &[u8],
    expected: Option<u64>,
) -> Result<ehpanda_image::ImageProbe, ImageError> {
    let head_len = bytes.len().min(PROBE_HEAD_LEN);
    let tail_start = bytes.len().saturating_sub(PROBE_TAIL_LEN);
    probe(
        &bytes[..head_len],
        &bytes[tail_start..],
        bytes.len() as u64,
        expected,
    )
}

fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    out.extend_from_slice(&[0, 0, 0, 0]);
    out
}

fn handcrafted_png_with_actl(frames: u32) -> Vec<u8> {
    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&4u32.to_be_bytes());
    ihdr.extend_from_slice(&5u32.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    out.extend_from_slice(&chunk(b"IHDR", &ihdr));
    let mut actl = Vec::new();
    actl.extend_from_slice(&frames.to_be_bytes());
    actl.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&chunk(b"acTL", &actl));
    let mut iend = Vec::new();
    iend.extend_from_slice(&0u32.to_be_bytes());
    iend.extend_from_slice(b"IEND");
    iend.extend_from_slice(&[0xAE, 0x42, 0x60, 0x82]);
    out.extend_from_slice(&iend);
    out
}

fn handcrafted_gif(frames: usize) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"GIF89a");
    out.extend_from_slice(&10u16.to_le_bytes());
    out.extend_from_slice(&20u16.to_le_bytes());
    out.extend_from_slice(&[0, 0, 0]);
    for _ in 0..frames {
        out.push(0x2C);
        out.extend_from_slice(&[0, 0, 0, 0]);
        out.extend_from_slice(&10u16.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.push(0);
        out.push(0x02);
        out.extend_from_slice(&[0x02, 0x4C, 0x01, 0x00]);
    }
    out.push(0x3B);
    out
}

fn webp_chunk(fourcc: &[u8; 4], data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(fourcc);
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(data);
    if data.len() % 2 == 1 {
        out.push(0);
    }
    out
}

fn handcrafted_webp_animated(frames: u32, width: u32, height: u32) -> Vec<u8> {
    let mut body = Vec::new();
    body.extend_from_slice(b"WEBP");
    let mut vp8x = Vec::new();
    vp8x.push(0x02);
    vp8x.extend_from_slice(&[0, 0, 0]);
    let w = width - 1;
    let h = height - 1;
    vp8x.push((w & 0xFF) as u8);
    vp8x.push(((w >> 8) & 0xFF) as u8);
    vp8x.push(((w >> 16) & 0xFF) as u8);
    vp8x.push((h & 0xFF) as u8);
    vp8x.push(((h >> 8) & 0xFF) as u8);
    vp8x.push(((h >> 16) & 0xFF) as u8);
    body.extend_from_slice(&webp_chunk(b"VP8X", &vp8x));
    body.extend_from_slice(&webp_chunk(b"ANIM", &[0u8; 6]));
    for _ in 0..frames {
        body.extend_from_slice(&webp_chunk(b"ANMF", &[0u8; 16]));
    }
    let riff_size = body.len() as u32;
    let mut out = Vec::new();
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(&body);
    out
}

#[test]
fn png_and_jpeg_probe_reports_dimensions_and_completeness() {
    let png = png_bytes(3, 2);
    let result = probe_full(&png, Some(png.len() as u64)).expect("png probe");
    assert_eq!(result.format, ImageFormat::Png);
    assert_eq!((result.width, result.height), (3, 2));
    assert_eq!(result.frames, Some(1));
    assert!(!result.animated);

    let jpeg = jpeg_bytes(4, 3);
    let result = probe_full(&jpeg, Some(jpeg.len() as u64)).expect("jpeg probe");
    assert_eq!(result.format, ImageFormat::Jpeg);
    assert_eq!((result.width, result.height), (4, 3));
    assert_eq!(result.frames, Some(1));

    let mut truncated = jpeg.clone();
    truncated.truncate(truncated.len() - 2);
    let error = probe_full(&truncated, Some(truncated.len() as u64)).unwrap_err();
    assert!(matches!(error, ImageError::ImageTruncated(_)), "{error:?}");

    let mut no_iend = png.clone();
    no_iend.truncate(no_iend.len() - 12);
    let error = probe_full(&no_iend, Some(no_iend.len() as u64)).unwrap_err();
    assert!(matches!(error, ImageError::ImageTruncated(_)), "{error:?}");

    let error = probe_full(&png, Some(png.len() as u64 + 5)).unwrap_err();
    assert!(matches!(error, ImageError::ImageTruncated(_)));
}

#[test]
fn apng_gif_webp_animation_metadata_is_detected_from_header_window() {
    let apng = handcrafted_png_with_actl(7);
    let result = probe_full(&apng, Some(apng.len() as u64)).expect("apng probe");
    assert_eq!(result.format, ImageFormat::Png);
    assert!(result.animated);
    assert_eq!(result.frames, Some(7));
    assert_eq!((result.width, result.height), (4, 5));

    let gif = handcrafted_gif(2);
    let result = probe_full(&gif, Some(gif.len() as u64)).expect("gif probe");
    assert_eq!(result.format, ImageFormat::Gif);
    assert_eq!((result.width, result.height), (10, 20));
    assert!(result.animated);
    assert_eq!(result.frames, Some(2));

    let webp = handcrafted_webp_animated(2, 11, 21);
    let result = probe_full(&webp, Some(webp.len() as u64)).expect("webp probe");
    assert_eq!(result.format, ImageFormat::WebP);
    assert_eq!((result.width, result.height), (11, 21));
    assert!(result.animated);
    assert_eq!(result.frames, Some(2));
}

#[test]
fn decode_first_frame_and_reject_html_or_garbage() {
    let png = png_bytes(2, 3);
    let decoded = decode_bytes(&png).expect("png decodes");
    assert_eq!(decoded.format, ImageFormat::Png);
    assert_eq!((decoded.width, decoded.height), (2, 3));
    assert_eq!(decoded.rgba.len(), 2 * 3 * 4);

    let gif_1x1 = [
        0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 0x01, 0x00, 0x01, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00,
        0x00, 0xFF, 0xFF, 0xFF, 0x21, 0xF9, 0x04, 0x01, 0x00, 0x00, 0x00, 0x00, 0x2C, 0x00, 0x00,
        0x00, 0x00, 0x01, 0x00, 0x01, 0x00, 0x00, 0x02, 0x02, 0x4C, 0x01, 0x00, 0x3B,
    ];
    let decoded = decode_bytes(&gif_1x1).expect("gif decodes");
    assert_eq!(decoded.format, ImageFormat::Gif);
    assert_eq!((decoded.width, decoded.height), (1, 1));

    let html = b"<!DOCTYPE html><html><body>error</body></html>";
    assert!(matches!(
        probe_full(html, None).unwrap_err(),
        ImageError::InvalidImage(_)
    ));
    let garbage = vec![0x12; 128];
    assert!(matches!(
        probe_full(&garbage, None).unwrap_err(),
        ImageError::InvalidImage(_)
    ));
}

fn test_cache(dir: &std::path::Path, verify_hash: bool, max_bytes: u64) -> DiskCache {
    DiskCache::new(&CacheConfig {
        root: dir.to_path_buf(),
        disk_max_bytes: max_bytes,
        disk_ttl: Duration::from_secs(3600),
        verify_hash_on_read: verify_hash,
        memory_decoded_max_bytes: 16 * 1024 * 1024,
    })
}

async fn store_image(cache: &DiskCache, key: PageCacheKey, bytes: &[u8]) {
    let probe_result = probe(
        &bytes[..bytes.len().min(PROBE_HEAD_LEN)],
        &bytes[bytes.len().saturating_sub(PROBE_TAIL_LEN)..],
        bytes.len() as u64,
        None,
    )
    .expect("probe");
    let temp = cache.temp_path(&key).await.expect("temp path");
    tokio::fs::write(&temp, bytes).await.expect("write temp");
    cache
        .commit_temp(
            &key,
            temp,
            &probe_result,
            &content_hash(bytes),
            bytes.len() as u64,
            Some("image/png".into()),
        )
        .await
        .expect("commit");
}

#[tokio::test]
async fn disk_cache_roundtrip_and_corruption_rejection() {
    let dir = tempfile::tempdir().unwrap();
    let cache = test_cache(dir.path(), true, 10 * 1024 * 1024);
    let key = PageCacheKey::new("123", 1, "https://img.example/1.png", "v1");
    let bytes = png_bytes(4, 3);
    store_image(&cache, key.clone(), &bytes).await;

    let hit = cache.get(&key).await.expect("disk hit");
    assert_eq!(hit.meta.width, 4);
    assert_eq!(hit.meta.height, 3);
    assert_eq!(hit.meta.content_hash, content_hash(&bytes));
    assert_eq!(tokio::fs::read(&hit.path).await.unwrap(), bytes);

    // Flip a pixel byte: the length/header remain valid, so only the hash check
    // can catch this class of corruption.
    let mut corrupted = tokio::fs::read(&hit.path).await.unwrap();
    let position = corrupted.len() / 2;
    corrupted[position] ^= 0xFF;
    tokio::fs::write(&hit.path, &corrupted).await.unwrap();
    assert!(cache.get(&key).await.is_none(), "hash mismatch must miss");
    assert!(!hit.path.exists(), "corrupt data file must be removed");
    let stats = cache.stats().await;
    assert_eq!(stats.entries, 0);

    // A replacement HTML body must never enter the cache via probe.
    let html = b"<html>error page</html>";
    assert!(probe(html, html, html.len() as u64, None).is_err());
}

#[tokio::test]
async fn disk_cache_ttl_and_lru_eviction() {
    let dir = tempfile::tempdir().unwrap();
    let cache = test_cache(dir.path(), true, 1024 * 1024);
    let key_a = PageCacheKey::new("123", 1, "https://img.example/a.png", "v1");
    let key_b = PageCacheKey::new("123", 2, "https://img.example/b.png", "v1");
    let a = png_bytes(8, 8);
    let b = png_bytes(8, 8);
    store_image(&cache, key_a.clone(), &a).await;
    store_image(&cache, key_b.clone(), &b).await;

    // Make A the more recently used entry, then force the budget down to one
    // image and evict: B must go first.
    let meta_a_path = dir
        .path()
        .join("pages/123")
        .join(format!("{}.json", key_a.digest()));
    let mut meta_a: serde_json::Value =
        serde_json::from_slice(&tokio::fs::read(&meta_a_path).await.unwrap()).unwrap();
    meta_a["last_used_at_unix"] =
        serde_json::json!(meta_a["last_used_at_unix"].as_u64().unwrap() + 100);
    tokio::fs::write(&meta_a_path, serde_json::to_vec(&meta_a).unwrap())
        .await
        .unwrap();

    cache.set_max_bytes((a.len() as u64).max(b.len() as u64));
    let evicted = cache.evict().await;
    assert!(evicted.removed >= 1);
    assert!(cache.get(&key_a).await.is_some(), "newer entry survives");
    assert!(cache.get(&key_b).await.is_none(), "older entry evicted");
}

#[tokio::test]
async fn disk_cache_ttl_expiry() {
    let dir = tempfile::tempdir().unwrap();
    let cache = DiskCache::new(&CacheConfig {
        root: dir.path().to_path_buf(),
        disk_max_bytes: 1024 * 1024,
        disk_ttl: Duration::from_secs(1),
        verify_hash_on_read: true,
        memory_decoded_max_bytes: 1024,
    });
    let key = PageCacheKey::new("123", 1, "https://img.example/t.png", "v1");
    store_image(&cache, key.clone(), &png_bytes(2, 2)).await;
    assert!(cache.get(&key).await.is_some());
    tokio::time::sleep(Duration::from_millis(1100)).await;
    assert!(cache.get(&key).await.is_none(), "expired entry misses");
}

#[test]
fn memory_decode_cache_lru_and_capacity() {
    let cache = MemoryDecodeCache::new(2 * 16);
    let make = |v: u8| {
        std::sync::Arc::new(ehpanda_image::DecodedImage {
            format: ImageFormat::Png,
            width: 2,
            height: 2,
            rgba: vec![v; 16],
            animated: false,
            frames: Some(1),
        })
    };
    cache.put("a".into(), make(1));
    cache.put("b".into(), make(2));
    assert!(cache.get("a").is_some());
    cache.put("c".into(), make(3));
    assert!(cache.get("a").is_some());
    assert!(cache.get("b").is_none());
    assert!(cache.get("c").is_some());
    assert_eq!(cache.stats().bytes, 32);
}
