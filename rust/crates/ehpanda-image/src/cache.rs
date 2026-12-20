use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncSeekExt};

use crate::error::ImageError;
use crate::validate::{probe, DecodedImage, ImageProbe, PROBE_HEAD_LEN, PROBE_TAIL_LEN};

/// Stable cache identity for one gallery page's image.  Includes the gallery
/// id, page index, the resolved image URL (which carries `keystamp`/version
/// changes) and a cache format version.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PageCacheKey {
    pub gallery_id: String,
    pub page_index: u32,
    pub image_url: String,
    pub version: String,
}

impl PageCacheKey {
    pub fn new(
        gallery_id: impl Into<String>,
        page_index: u32,
        image_url: impl Into<String>,
        version: impl Into<String>,
    ) -> Self {
        Self {
            gallery_id: gallery_id.into(),
            page_index,
            image_url: image_url.into(),
            version: version.into(),
        }
    }

    /// SHA-256 over the canonical key string.  Used as the in-flight and
    /// cache-memory map key.
    pub fn digest(&self) -> String {
        let mut hasher = Sha256::new();
        hasher.update(self.gallery_id.as_bytes());
        hasher.update([0]);
        hasher.update(self.page_index.to_le_bytes());
        hasher.update([0]);
        hasher.update(self.image_url.as_bytes());
        hasher.update([0]);
        hasher.update(self.version.as_bytes());
        hex(&hasher.finalize())
    }
}

fn hex(bytes: &[u8]) -> String {
    const TABLE: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(TABLE[(byte >> 4) as usize] as char);
        out.push(TABLE[(byte & 0x0f) as usize] as char);
    }
    out
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CacheMeta {
    pub key: PageCacheKey,
    pub content_hash: String,
    /// File name inside the gallery's cache directory.
    pub data_file: String,
    pub byte_len: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    pub format: String,
    pub width: u32,
    pub height: u32,
    pub animated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frames: Option<u32>,
    pub created_at_unix: u64,
    pub last_used_at_unix: u64,
}

/// A validated image file on disk plus its metadata.  Bytes are intentionally
/// not kept here: prefetching never decodes and never holds a whole image in
/// memory; display-time decoding reads the file through `ImageClient::decode`.
#[derive(Debug, Clone)]
pub struct DownloadedImage {
    pub key: PageCacheKey,
    pub meta: CacheMeta,
    pub path: PathBuf,
}

pub fn content_hash(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

#[derive(Debug, Clone)]
pub struct CacheConfig {
    pub root: PathBuf,
    pub disk_max_bytes: u64,
    pub disk_ttl: Duration,
    pub verify_hash_on_read: bool,
    pub memory_decoded_max_bytes: u64,
}

impl Default for CacheConfig {
    fn default() -> Self {
        let root = std::env::var_os("EHPANDA_CACHE_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("ehpanda-rs-cache"));
        Self {
            root,
            disk_max_bytes: 1024 * 1024 * 1024,
            disk_ttl: Duration::from_secs(30 * 24 * 60 * 60),
            verify_hash_on_read: true,
            memory_decoded_max_bytes: 256 * 1024 * 1024,
        }
    }
}

fn safe_segment(input: &str) -> String {
    let sanitized: String = input
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if sanitized.is_empty() {
        "_".to_string()
    } else {
        sanitized
    }
}

/// Disk cache with atomic `.part` -> immutable data file -> metadata commit.
#[derive(Debug)]
pub struct DiskCache {
    root: PathBuf,
    max_bytes: AtomicU64,
    ttl: Duration,
    verify_hash_on_read: bool,
    temp_counter: AtomicU64,
    evict_lock: tokio::sync::Mutex<()>,
}

impl DiskCache {
    pub fn new(config: &CacheConfig) -> Self {
        Self {
            root: config.root.clone(),
            max_bytes: AtomicU64::new(config.disk_max_bytes),
            ttl: config.disk_ttl,
            verify_hash_on_read: config.verify_hash_on_read,
            temp_counter: AtomicU64::new(1),
            evict_lock: tokio::sync::Mutex::new(()),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn set_max_bytes(&self, max_bytes: u64) {
        self.max_bytes.store(max_bytes, Ordering::Relaxed);
    }

    pub fn set_verify_hash_on_read(&mut self, verify: bool) {
        self.verify_hash_on_read = verify;
    }

    /// Ensures the gallery directory exists and returns a unique `.part` path.
    pub async fn temp_path(&self, key: &PageCacheKey) -> Result<PathBuf, ImageError> {
        let dir = self.gallery_dir(key);
        tokio::fs::create_dir_all(&dir)
            .await
            .map_err(|e| ImageError::Io(format!("create cache dir: {e}")))?;
        let stem = key.digest();
        let unique = self.temp_counter.fetch_add(1, Ordering::Relaxed);
        Ok(dir.join(format!("{stem}.part-{}-{unique}", std::process::id())))
    }

    fn gallery_dir(&self, key: &PageCacheKey) -> PathBuf {
        self.root.join("pages").join(safe_segment(&key.gallery_id))
    }

    fn meta_path(&self, key: &PageCacheKey) -> PathBuf {
        self.gallery_dir(key).join(format!("{}.json", key.digest()))
    }

    fn data_path(&self, key: &PageCacheKey, data_file: &str) -> PathBuf {
        self.gallery_dir(key).join(data_file)
    }

    /// Commits a validated `.part` file: rename it to a content-addressed data
    /// file, then atomically replace the metadata JSON.
    #[allow(clippy::too_many_arguments)]
    pub async fn commit_temp(
        &self,
        key: &PageCacheKey,
        temp_path: PathBuf,
        probe_result: &ImageProbe,
        content_hash: &str,
        byte_len: u64,
        content_type: Option<String>,
    ) -> Result<CacheMeta, ImageError> {
        let stem = key.digest();
        let short = &content_hash[..content_hash.len().min(16)];
        let data_file = format!("{stem}-{short}.{}", probe_result.format.extension());
        let data_path = self.data_path(key, &data_file);

        if data_path.exists() {
            // Identical content already present; drop the temp file.
            let _ = tokio::fs::remove_file(&temp_path).await;
        } else {
            if let Err(error) = tokio::fs::rename(&temp_path, &data_path).await {
                let _ = tokio::fs::remove_file(&temp_path).await;
                return Err(ImageError::Io(format!("commit image file: {error}")));
            }
        }

        let now = now_unix();
        let meta = CacheMeta {
            key: key.clone(),
            content_hash: content_hash.to_string(),
            data_file: data_file.clone(),
            byte_len,
            content_type,
            format: format!("{:?}", probe_result.format).to_ascii_lowercase(),
            width: probe_result.width,
            height: probe_result.height,
            animated: probe_result.animated,
            frames: probe_result.frames,
            created_at_unix: now,
            last_used_at_unix: now,
        };
        let meta_path = self.meta_path(key);
        self.write_meta_atomic(&meta_path, &meta).await?;

        // Best-effort cleanup of older content versions for the same page key.
        self.cleanup_old_data(&self.gallery_dir(key), &stem, &data_file)
            .await;

        Ok(meta)
    }

    async fn write_meta_atomic(
        &self,
        meta_path: &Path,
        meta: &CacheMeta,
    ) -> Result<(), ImageError> {
        let bytes = serde_json::to_vec(meta)
            .map_err(|e| ImageError::Io(format!("serialize cache meta: {e}")))?;
        let unique = self.temp_counter.fetch_add(1, Ordering::Relaxed);
        let tmp = meta_path.with_extension(format!("json.tmp-{}-{unique}", std::process::id()));
        tokio::fs::write(&tmp, &bytes)
            .await
            .map_err(|e| ImageError::Io(format!("write cache meta: {e}")))?;
        // `std::fs::rename` over an existing file fails on Windows; remove the
        // old metadata first (small window, and a missing meta is treated as a
        // cache miss rather than a corrupt hit).
        if tokio::fs::try_exists(meta_path).await.unwrap_or(false) {
            let _ = tokio::fs::remove_file(meta_path).await;
        }
        if let Err(error) = tokio::fs::rename(&tmp, meta_path).await {
            let _ = tokio::fs::remove_file(&tmp).await;
            return Err(ImageError::Io(format!("commit cache meta: {error}")));
        }
        Ok(())
    }

    async fn cleanup_old_data(&self, dir: &Path, stem: &str, keep: &str) {
        let Ok(mut entries) = tokio::fs::read_dir(dir).await else {
            return;
        };
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name().to_string_lossy().to_string();
            if name == keep {
                continue;
            }
            if name.starts_with(stem) && name.contains('.') && !name.ends_with(".json") {
                let _ = tokio::fs::remove_file(entry.path()).await;
            }
        }
    }

    /// Reads and validates a cached page.  Any length/header/hash mismatch
    /// removes both files and returns a miss, so a damaged file can never be
    /// served as a hit.
    pub async fn get(&self, key: &PageCacheKey) -> Option<DownloadedImage> {
        let meta_path = self.meta_path(key);
        let meta_bytes = tokio::fs::read(&meta_path).await.ok()?;
        let mut meta: CacheMeta = serde_json::from_slice(&meta_bytes).ok()?;
        let data_path = self.data_path(key, &meta.data_file);

        let now = now_unix();
        if self.ttl.as_secs() > 0
            && now.saturating_sub(meta.last_used_at_unix) >= self.ttl.as_secs()
        {
            self.remove_files(&meta_path, &data_path).await;
            return None;
        }

        let valid = self.validate_cached_file(&data_path, key, &meta).await;
        if !valid {
            self.remove_files(&meta_path, &data_path).await;
            return None;
        }

        meta.last_used_at_unix = now;
        let _ = self.write_meta_atomic(&meta_path, &meta).await;
        Some(DownloadedImage {
            key: key.clone(),
            meta,
            path: data_path,
        })
    }

    async fn validate_cached_file(
        &self,
        data_path: &Path,
        key: &PageCacheKey,
        meta: &CacheMeta,
    ) -> bool {
        if meta.key != *key {
            return false;
        }
        let Ok(mut file) = tokio::fs::File::open(data_path).await else {
            return false;
        };
        let Ok(file_meta) = file.metadata().await else {
            return false;
        };
        if file_meta.len() != meta.byte_len || meta.byte_len == 0 {
            return false;
        }
        let (head, tail, hash_ok) = if self.verify_hash_on_read {
            let mut bytes = Vec::with_capacity(meta.byte_len as usize);
            if file.read_to_end(&mut bytes).await.is_err() || bytes.len() as u64 != meta.byte_len {
                return false;
            }
            let head_len = bytes.len().min(PROBE_HEAD_LEN);
            let tail_start = bytes.len().saturating_sub(PROBE_TAIL_LEN);
            let hash_ok = content_hash(&bytes) == meta.content_hash;
            (
                bytes[..head_len].to_vec(),
                bytes[tail_start..].to_vec(),
                hash_ok,
            )
        } else {
            let head_len = (meta.byte_len as usize).min(PROBE_HEAD_LEN);
            let mut head = vec![0u8; head_len];
            if file.read_exact(&mut head).await.is_err() {
                return false;
            }
            let tail_len = (meta.byte_len as usize).min(PROBE_TAIL_LEN);
            if file
                .seek(std::io::SeekFrom::End(-(tail_len as i64)))
                .await
                .is_err()
            {
                return false;
            }
            let mut tail = vec![0u8; tail_len];
            if file.read_exact(&mut tail).await.is_err() {
                return false;
            }
            (head, tail, true)
        };
        if !hash_ok {
            return false;
        }
        match probe(&head, &tail, meta.byte_len, None) {
            Ok(probe_result) => {
                probe_result.width == meta.width
                    && probe_result.height == meta.height
                    && format!("{:?}", probe_result.format).to_ascii_lowercase() == meta.format
            }
            Err(_) => false,
        }
    }

    async fn remove_files(&self, meta_path: &Path, data_path: &Path) {
        let _ = tokio::fs::remove_file(meta_path).await;
        let _ = tokio::fs::remove_file(data_path).await;
    }

    pub async fn remove(&self, key: &PageCacheKey) {
        let meta_path = self.meta_path(key);
        if let Ok(meta_bytes) = tokio::fs::read(&meta_path).await {
            if let Ok(meta) = serde_json::from_slice::<CacheMeta>(&meta_bytes) {
                let data_path = self.data_path(key, &meta.data_file);
                self.remove_files(&meta_path, &data_path).await;
                return;
            }
        }
        let _ = tokio::fs::remove_file(meta_path).await;
    }

    /// Removes expired entries and then the least-recently-used entries until
    /// the total byte size is within the configured budget.
    pub async fn evict(&self) -> EvictionStats {
        let _guard = self.evict_lock.lock().await;
        let mut stats = EvictionStats::default();
        let pages_root = self.root.join("pages");
        let Ok(mut galleries) = tokio::fs::read_dir(&pages_root).await else {
            return stats;
        };
        let now = now_unix();
        let ttl = self.ttl.as_secs();
        let mut entries: Vec<(u64, u64, PathBuf, PathBuf)> = Vec::new();

        while let Ok(Some(gallery)) = galleries.next_entry().await {
            let Ok(mut files) = tokio::fs::read_dir(gallery.path()).await else {
                continue;
            };
            while let Ok(Some(file)) = files.next_entry().await {
                let path = file.path();
                let name = file.file_name().to_string_lossy().to_string();
                if !name.ends_with(".json") || name.contains(".tmp-") {
                    continue;
                }
                let Ok(meta_bytes) = tokio::fs::read(&path).await else {
                    continue;
                };
                let Ok(meta) = serde_json::from_slice::<CacheMeta>(&meta_bytes) else {
                    let _ = tokio::fs::remove_file(&path).await;
                    stats.removed += 1;
                    continue;
                };
                let data_path = path.with_file_name(&meta.data_file);
                if ttl > 0 && now.saturating_sub(meta.last_used_at_unix) >= ttl {
                    self.remove_files(&path, &data_path).await;
                    stats.removed += 1;
                    stats.freed_bytes += meta.byte_len;
                    continue;
                }
                entries.push((meta.last_used_at_unix, meta.byte_len, path, data_path));
            }
        }

        let max_bytes = self.max_bytes.load(Ordering::Relaxed);
        let mut total: u64 = entries.iter().map(|(_, len, _, _)| *len).sum();
        if total > max_bytes {
            entries.sort_by_key(|(last_used, _, _, _)| *last_used);
            for (_, len, meta_path, data_path) in entries {
                if total <= max_bytes {
                    break;
                }
                self.remove_files(&meta_path, &data_path).await;
                total = total.saturating_sub(len);
                stats.removed += 1;
                stats.freed_bytes += len;
            }
        }
        stats.bytes_remaining = total;
        stats
    }

    pub async fn stats(&self) -> DiskCacheStats {
        let mut total_bytes = 0u64;
        let mut entries = 0usize;
        let pages_root = self.root.join("pages");
        let Ok(mut galleries) = tokio::fs::read_dir(&pages_root).await else {
            return DiskCacheStats::default();
        };
        while let Ok(Some(gallery)) = galleries.next_entry().await {
            let Ok(mut files) = tokio::fs::read_dir(gallery.path()).await else {
                continue;
            };
            while let Ok(Some(file)) = files.next_entry().await {
                let name = file.file_name().to_string_lossy().to_string();
                if !name.ends_with(".json") || name.contains(".tmp-") {
                    continue;
                }
                if let Ok(meta_bytes) = tokio::fs::read(file.path()).await {
                    if let Ok(meta) = serde_json::from_slice::<CacheMeta>(&meta_bytes) {
                        total_bytes += meta.byte_len;
                        entries += 1;
                    }
                }
            }
        }
        DiskCacheStats {
            entries,
            bytes: total_bytes,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EvictionStats {
    pub removed: u64,
    pub freed_bytes: u64,
    pub bytes_remaining: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskCacheStats {
    pub entries: usize,
    pub bytes: u64,
}

#[derive(Debug)]
struct DecodedEntry {
    image: Arc<DecodedImage>,
    tick: u64,
}

#[derive(Debug)]
struct DecodedLru {
    map: HashMap<String, DecodedEntry>,
    order: BTreeMap<u64, String>,
    tick: u64,
    bytes: u64,
    capacity: u64,
    hits: u64,
    misses: u64,
}

/// Bounded LRU for decoded RGBA frames.  Cost is the decoded byte size, not the
/// compressed file size, so a small JPEG that expands to 50 MB is charged 50 MB.
#[derive(Debug)]
pub struct MemoryDecodeCache {
    inner: Mutex<DecodedLru>,
}

impl MemoryDecodeCache {
    pub fn new(capacity_bytes: u64) -> Self {
        Self {
            inner: Mutex::new(DecodedLru {
                map: HashMap::new(),
                order: BTreeMap::new(),
                tick: 0,
                bytes: 0,
                capacity: capacity_bytes,
                hits: 0,
                misses: 0,
            }),
        }
    }

    pub fn get(&self, key: &str) -> Option<Arc<DecodedImage>> {
        let mut guard = self.inner.lock();
        let tick = {
            guard.tick += 1;
            guard.tick
        };
        let Some(entry) = guard.map.get_mut(key) else {
            guard.misses += 1;
            return None;
        };
        let old_tick = entry.tick;
        entry.tick = tick;
        let image = entry.image.clone();
        guard.order.remove(&old_tick);
        guard.order.insert(tick, key.to_string());
        guard.hits += 1;
        Some(image)
    }

    pub fn put(&self, key: String, image: Arc<DecodedImage>) {
        let mut guard = self.inner.lock();
        let cost = image.byte_len();
        let new_tick = {
            guard.tick += 1;
            guard.tick
        };
        if let Some(old) = guard.map.remove(&key) {
            guard.order.remove(&old.tick);
            guard.bytes = guard.bytes.saturating_sub(old.image.byte_len());
        }
        guard.bytes += cost;
        guard.order.insert(new_tick, key.clone());
        guard.map.insert(
            key,
            DecodedEntry {
                image,
                tick: new_tick,
            },
        );
        while guard.bytes > guard.capacity {
            let Some((&oldest_tick, _)) = guard.order.iter().next() else {
                break;
            };
            let Some(old_key) = guard.order.remove(&oldest_tick) else {
                break;
            };
            if let Some(old) = guard.map.remove(&old_key) {
                guard.bytes = guard.bytes.saturating_sub(old.image.byte_len());
            }
        }
    }

    pub fn remove(&self, key: &str) {
        let mut guard = self.inner.lock();
        if let Some(old) = guard.map.remove(key) {
            guard.order.remove(&old.tick);
            guard.bytes = guard.bytes.saturating_sub(old.image.byte_len());
        }
    }

    pub fn clear(&self) {
        let mut guard = self.inner.lock();
        guard.map.clear();
        guard.order.clear();
        guard.bytes = 0;
    }

    pub fn stats(&self) -> MemoryCacheStats {
        let guard = self.inner.lock();
        MemoryCacheStats {
            entries: guard.map.len(),
            bytes: guard.bytes,
            capacity_bytes: guard.capacity,
            hits: guard.hits,
            misses: guard.misses,
        }
    }

    pub fn set_capacity(&self, capacity_bytes: u64) {
        let mut guard = self.inner.lock();
        guard.capacity = capacity_bytes;
        while guard.bytes > guard.capacity {
            let Some((&oldest_tick, _)) = guard.order.iter().next() else {
                break;
            };
            let Some(old_key) = guard.order.remove(&oldest_tick) else {
                break;
            };
            if let Some(old) = guard.map.remove(&old_key) {
                guard.bytes = guard.bytes.saturating_sub(old.image.byte_len());
            }
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct MemoryCacheStats {
    pub entries: usize,
    pub bytes: u64,
    pub capacity_bytes: u64,
    pub hits: u64,
    pub misses: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decoded(width: u32, height: u32) -> Arc<DecodedImage> {
        Arc::new(DecodedImage {
            format: crate::validate::ImageFormat::Png,
            width,
            height,
            rgba: vec![0u8; (width * height * 4) as usize],
            animated: false,
            frames: Some(1),
        })
    }

    #[test]
    fn memory_cache_evicts_least_recently_used() {
        let cache = MemoryDecodeCache::new(2 * 16);
        cache.put("a".into(), decoded(2, 2));
        cache.put("b".into(), decoded(2, 2));
        assert!(cache.get("a").is_some());
        cache.put("c".into(), decoded(2, 2));
        assert!(cache.get("a").is_some());
        assert!(cache.get("b").is_none());
        assert!(cache.get("c").is_some());
        assert_eq!(cache.stats().bytes, 32);
    }

    #[test]
    fn cache_key_depends_on_url_and_page() {
        let base = PageCacheKey::new("1", 1, "https://a/1.jpg", "v1");
        let other_page = PageCacheKey::new("1", 2, "https://a/1.jpg", "v1");
        let other_url = PageCacheKey::new("1", 1, "https://a/2.jpg", "v1");
        assert_ne!(base.digest(), other_page.digest());
        assert_ne!(base.digest(), other_url.digest());
    }
}
