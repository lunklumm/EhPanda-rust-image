use std::sync::atomic::{AtomicU64, Ordering};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

fn percentile(values: &mut [f64], p: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let rank = ((p / 100.0) * values.len() as f64).ceil() as usize;
    let index = rank.saturating_sub(1).min(values.len() - 1);
    values[index]
}

#[derive(Debug, Default)]
pub struct ClientMetrics {
    pub memory_cache_hits: AtomicU64,
    pub disk_cache_hits: AtomicU64,
    pub cache_misses: AtomicU64,
    pub network_requests: AtomicU64,
    pub retries: AtomicU64,
    pub single_flight_joins: AtomicU64,
    pub bytes_downloaded: AtomicU64,
    pub validation_failures: AtomicU64,
    pub decode_count: AtomicU64,
    pub decode_cache_hits: AtomicU64,
    pub download_ms: Mutex<Vec<f64>>,
}

impl ClientMetrics {
    pub fn inc(counter: &AtomicU64) {
        counter.fetch_add(1, Ordering::Relaxed);
    }

    pub fn add(counter: &AtomicU64, value: u64) {
        counter.fetch_add(value, Ordering::Relaxed);
    }

    pub fn report(&self) -> ClientMetricsReport {
        let memory_hits = self.memory_cache_hits.load(Ordering::Relaxed);
        let disk_hits = self.disk_cache_hits.load(Ordering::Relaxed);
        let misses = self.cache_misses.load(Ordering::Relaxed);
        let total_lookups = disk_hits + misses;
        let hit_rate = if total_lookups == 0 {
            0.0
        } else {
            disk_hits as f64 / total_lookups as f64
        };
        let mut download_ms = self.download_ms.lock().clone();
        ClientMetricsReport {
            memory_cache_hits: memory_hits,
            disk_cache_hits: disk_hits,
            cache_misses: misses,
            cache_hit_rate: hit_rate,
            network_requests: self.network_requests.load(Ordering::Relaxed),
            retries: self.retries.load(Ordering::Relaxed),
            single_flight_joins: self.single_flight_joins.load(Ordering::Relaxed),
            bytes_downloaded: self.bytes_downloaded.load(Ordering::Relaxed),
            validation_failures: self.validation_failures.load(Ordering::Relaxed),
            decode_count: self.decode_count.load(Ordering::Relaxed),
            decode_cache_hits: self.decode_cache_hits.load(Ordering::Relaxed),
            download_ms_p50: percentile(&mut download_ms, 50.0),
            download_ms_p95: percentile(&mut download_ms, 95.0),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ClientMetricsReport {
    pub memory_cache_hits: u64,
    pub disk_cache_hits: u64,
    pub cache_misses: u64,
    pub cache_hit_rate: f64,
    pub network_requests: u64,
    pub retries: u64,
    pub single_flight_joins: u64,
    pub bytes_downloaded: u64,
    pub validation_failures: u64,
    pub decode_count: u64,
    pub decode_cache_hits: u64,
    pub download_ms_p50: f64,
    pub download_ms_p95: f64,
}

#[derive(Debug, Default)]
pub struct ReaderMetrics {
    pub page_requests: AtomicU64,
    pub prefetch_requests: AtomicU64,
    pub duplicate_prefetch_suppressed: AtomicU64,
    pub pages_ready: AtomicU64,
    pub pages_failed: AtomicU64,
    pub retries: AtomicU64,
    pub recovered_failures: AtomicU64,
    pub prefetch_cancelled: AtomicU64,
    pub resolve_ms: Mutex<Vec<f64>>,
    pub download_ms: Mutex<Vec<f64>>,
    pub download_ttfb_ms: Mutex<Vec<f64>>,
    pub page_total_ms: Mutex<Vec<f64>>,
}

impl ReaderMetrics {
    pub fn report(&self) -> ReaderMetricsReport {
        let mut resolve = self.resolve_ms.lock().clone();
        let mut download = self.download_ms.lock().clone();
        let mut ttfb = self.download_ttfb_ms.lock().clone();
        let mut total = self.page_total_ms.lock().clone();
        ReaderMetricsReport {
            page_requests: self.page_requests.load(Ordering::Relaxed),
            prefetch_requests: self.prefetch_requests.load(Ordering::Relaxed),
            duplicate_prefetch_suppressed: self
                .duplicate_prefetch_suppressed
                .load(Ordering::Relaxed),
            pages_ready: self.pages_ready.load(Ordering::Relaxed),
            pages_failed: self.pages_failed.load(Ordering::Relaxed),
            retries: self.retries.load(Ordering::Relaxed),
            recovered_failures: self.recovered_failures.load(Ordering::Relaxed),
            prefetch_cancelled: self.prefetch_cancelled.load(Ordering::Relaxed),
            resolve_ms_p50: percentile(&mut resolve, 50.0),
            resolve_ms_p95: percentile(&mut resolve, 95.0),
            download_ms_p50: percentile(&mut download, 50.0),
            download_ms_p95: percentile(&mut download, 95.0),
            download_ttfb_ms_p50: percentile(&mut ttfb, 50.0),
            page_total_ms_p50: percentile(&mut total, 50.0),
            page_total_ms_p95: percentile(&mut total, 95.0),
            page_total_samples: total.len(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ReaderMetricsReport {
    pub page_requests: u64,
    pub prefetch_requests: u64,
    pub duplicate_prefetch_suppressed: u64,
    pub pages_ready: u64,
    pub pages_failed: u64,
    pub retries: u64,
    pub recovered_failures: u64,
    pub prefetch_cancelled: u64,
    pub resolve_ms_p50: f64,
    pub resolve_ms_p95: f64,
    pub download_ms_p50: f64,
    pub download_ms_p95: f64,
    pub download_ttfb_ms_p50: f64,
    pub page_total_ms_p50: f64,
    pub page_total_ms_p95: f64,
    pub page_total_samples: usize,
}
