use serde::{Deserialize, Serialize};

/// Image pipeline errors.  Mirrors the list in the handoff document and keeps
/// "expired image URL", "auth required", "expunged" and "decode failed" apart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
pub enum ImageError {
    #[error("network timeout: {0}")]
    NetworkTimeout(String),
    #[error("network error: {0}")]
    Network(String),
    #[error("rate limited (retry after {retry_after_secs:?}s)")]
    RateLimited { retry_after_secs: Option<u64> },
    #[error("auth required")]
    AuthRequired,
    #[error("expunged: {0}")]
    Expunged(String),
    #[error("not found")]
    NotFound,
    #[error("image host URL expired")]
    ImageHostExpired,
    #[error("image decode failed: {0}")]
    ImageDecodeFailed(String),
    #[error("image truncated: {0}")]
    ImageTruncated(String),
    #[error("invalid image: {0}")]
    InvalidImage(String),
    #[error("parse failed: {0}")]
    ParseFailed(String),
    #[error("http status {0}")]
    HttpStatus(u16),
    #[error("cancelled")]
    Cancelled,
    #[error("io error: {0}")]
    Io(String),
    #[error("unknown: {0}")]
    Unknown(String),
}

impl ImageError {
    pub fn code(&self) -> &'static str {
        match self {
            ImageError::NetworkTimeout(_) => "network_timeout",
            ImageError::Network(_) => "network",
            ImageError::RateLimited { .. } => "rate_limited",
            ImageError::AuthRequired => "auth_required",
            ImageError::Expunged(_) => "expunged",
            ImageError::NotFound => "not_found",
            ImageError::ImageHostExpired => "image_host_expired",
            ImageError::ImageDecodeFailed(_) => "image_decode_failed",
            ImageError::ImageTruncated(_) => "image_truncated",
            ImageError::InvalidImage(_) => "invalid_image",
            ImageError::ParseFailed(_) => "parse_failed",
            ImageError::HttpStatus(_) => "http_status",
            ImageError::Cancelled => "cancelled",
            ImageError::Io(_) => "io",
            ImageError::Unknown(_) => "unknown",
        }
    }

    pub fn is_retryable(&self) -> bool {
        matches!(
            self,
            ImageError::NetworkTimeout(_)
                | ImageError::Network(_)
                | ImageError::RateLimited { .. }
                | ImageError::ImageTruncated(_)
                | ImageError::Unknown(_)
                | ImageError::HttpStatus(500..=599)
        )
    }

    pub fn user_message_zh(&self) -> String {
        match self {
            ImageError::NetworkTimeout(_) => "下载超时，可重试".to_string(),
            ImageError::Network(_) => "网络错误，可重试".to_string(),
            ImageError::RateLimited { .. } => "图片主机限速，稍后重试".to_string(),
            ImageError::AuthRequired => "登录失效，需要重新登录".to_string(),
            ImageError::Expunged(reason) => format!("作品已下架：{reason}"),
            ImageError::NotFound => "图片不存在".to_string(),
            ImageError::ImageHostExpired => "图片地址已过期，已尝试重新解析".to_string(),
            ImageError::ImageDecodeFailed(what) => format!("图片解码失败：{what}"),
            ImageError::ImageTruncated(what) => format!("图片下载不完整：{what}"),
            ImageError::InvalidImage(what) => format!("响应不是有效图片：{what}"),
            ImageError::ParseFailed(what) => format!("图片页解析失败：{what}"),
            ImageError::HttpStatus(code) => format!("图片主机返回 HTTP {code}"),
            ImageError::Cancelled => "已取消".to_string(),
            ImageError::Io(what) => format!("本地缓存读写失败：{what}"),
            ImageError::Unknown(what) => format!("未知错误：{what}"),
        }
    }
}

impl From<ehpanda_core::EhError> for ImageError {
    fn from(error: ehpanda_core::EhError) -> Self {
        use ehpanda_core::EhError as E;
        match error {
            E::NetworkTimeout(m) => ImageError::NetworkTimeout(m),
            E::Network(m) => ImageError::Network(m),
            E::RateLimited { retry_after_secs } => ImageError::RateLimited { retry_after_secs },
            E::AuthRequired | E::LoginRejected(_) => ImageError::AuthRequired,
            E::CloudflareChallenge => ImageError::AuthRequired,
            E::Expunged(reason) | E::CopyrightClaim(reason) => ImageError::Expunged(reason),
            E::NotFound => ImageError::NotFound,
            E::ImageLimitReached => ImageError::AuthRequired,
            E::IpBanned(what) => ImageError::Network(what),
            E::ParseFailed(what) => ImageError::ParseFailed(what),
            E::HttpStatus(code) => ImageError::HttpStatus(code),
            E::Cancelled => ImageError::Cancelled,
            E::Unknown(what) => ImageError::Unknown(what),
        }
    }
}

/// Errors at the reader/page level: either an API/parse failure (login wall,
/// expunged gallery, missing page) or an image pipeline failure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
pub enum ReaderError {
    #[error(transparent)]
    Image(#[from] ImageError),
    #[error(transparent)]
    Api(#[from] ehpanda_core::EhError),
    #[error("invalid page {0}")]
    InvalidPage(u32),
    #[error("cancelled")]
    Cancelled,
}

impl ReaderError {
    pub fn code(&self) -> &'static str {
        match self {
            ReaderError::Image(error) => error.code(),
            ReaderError::Api(error) => error.code(),
            ReaderError::InvalidPage(_) => "invalid_page",
            ReaderError::Cancelled => "cancelled",
        }
    }

    pub fn user_message_zh(&self) -> String {
        match self {
            ReaderError::Image(error) => error.user_message_zh(),
            ReaderError::Api(error) => error.user_message_zh(),
            ReaderError::InvalidPage(page) => format!("页码无效：{page}"),
            ReaderError::Cancelled => "已取消".to_string(),
        }
    }

    pub fn is_cancelled(&self) -> bool {
        matches!(self, ReaderError::Cancelled)
            || matches!(self, ReaderError::Image(ImageError::Cancelled))
            || matches!(self, ReaderError::Api(ehpanda_core::EhError::Cancelled))
    }
}
