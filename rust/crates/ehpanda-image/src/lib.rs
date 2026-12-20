//! Image pipeline: streaming download, validation, atomic cache, resolver,
//! request coalescing, priority prefetch scheduling and lazy decoding.

pub mod cache;
pub mod download;
pub mod error;
pub mod metrics;
pub mod reader;
pub mod resolver;
pub mod validate;

pub use cache::{
    CacheConfig, CacheMeta, DiskCache, DownloadedImage, MemoryDecodeCache, PageCacheKey,
};
pub use download::{
    DownloadEvent, DownloadProgress, ImageClient, ImageClientConfig, ImageClientStats,
};
pub use error::{ImageError, ReaderError};
pub use metrics::{ClientMetricsReport, ReaderMetricsReport};
pub use reader::{
    PageSnapshot, PageStatus, PageTiming, Reader, ReaderConfig, ReaderEvent, ReaderGallery,
};
pub use resolver::{ImageResolver, ResolvedImage, ResolverConfig};
pub use validate::{decode_bytes, probe, DecodedImage, ImageFormat, ImageProbe};
