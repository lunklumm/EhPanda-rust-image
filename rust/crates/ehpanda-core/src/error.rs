use serde::{Deserialize, Serialize};

/// Errors surfaced by the E-Hentai/ExHentai API layer.
///
/// The Swift implementation collapses almost every transport/parse failure into
/// `networkingFailed` / `parseFailed`.  The Rust port keeps the same user-visible
/// buckets while preserving *why* a request failed, which the reader needs to
/// decide between retrying, re-resolving an image URL, or telling the user that
/// the login expired.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
pub enum EhError {
    #[error("network timeout: {0}")]
    NetworkTimeout(String),
    #[error("network error: {0}")]
    Network(String),
    #[error("rate limited (retry after {retry_after_secs:?}s)")]
    RateLimited { retry_after_secs: Option<u64> },
    #[error("login required")]
    AuthRequired,
    #[error("login rejected: {0:?}")]
    LoginRejected(Option<String>),
    #[error("cloudflare challenge")]
    CloudflareChallenge,
    #[error("expunged: {0}")]
    Expunged(String),
    #[error("copyright claim by {0}")]
    CopyrightClaim(String),
    #[error("not found")]
    NotFound,
    #[error("image limit reached")]
    ImageLimitReached,
    #[error("ip banned: {0}")]
    IpBanned(String),
    #[error("parse failed: {0}")]
    ParseFailed(String),
    #[error("http status {0}")]
    HttpStatus(u16),
    #[error("cancelled")]
    Cancelled,
    #[error("unknown: {0}")]
    Unknown(String),
}

impl EhError {
    /// Matches the Swift `AppError.isRetryable` buckets.
    pub fn is_retryable(&self) -> bool {
        matches!(
            self,
            EhError::NetworkTimeout(_)
                | EhError::Network(_)
                | EhError::RateLimited { .. }
                | EhError::LoginRejected(_)
                | EhError::ParseFailed(_)
                | EhError::Unknown(_)
                | EhError::HttpStatus(500..=599)
        )
    }

    /// Short machine-readable code used by CLI JSON output and metrics.
    pub fn code(&self) -> &'static str {
        match self {
            EhError::NetworkTimeout(_) => "network_timeout",
            EhError::Network(_) => "network",
            EhError::RateLimited { .. } => "rate_limited",
            EhError::AuthRequired => "auth_required",
            EhError::LoginRejected(_) => "login_rejected",
            EhError::CloudflareChallenge => "cloudflare_challenge",
            EhError::Expunged(_) => "expunged",
            EhError::CopyrightClaim(_) => "copyright_claim",
            EhError::NotFound => "not_found",
            EhError::ImageLimitReached => "image_limit_reached",
            EhError::IpBanned(_) => "ip_banned",
            EhError::ParseFailed(_) => "parse_failed",
            EhError::HttpStatus(_) => "http_status",
            EhError::Cancelled => "cancelled",
            EhError::Unknown(_) => "unknown",
        }
    }

    /// User-facing Chinese label.  Deliberately distinguishes "login expired",
    /// "network failure" and "expunged" instead of calling all of them "已下架".
    pub fn user_message_zh(&self) -> String {
        match self {
            EhError::NetworkTimeout(_) => "网络超时，可重试".to_string(),
            EhError::Network(_) => "网络错误，可重试".to_string(),
            EhError::RateLimited { .. } => "请求过于频繁，稍后自动重试".to_string(),
            EhError::AuthRequired => "登录失效，需要重新登录".to_string(),
            EhError::LoginRejected(reason) => match reason {
                Some(reason) => format!("登录被拒绝：{reason}"),
                None => "登录被拒绝".to_string(),
            },
            EhError::CloudflareChallenge => "站点要求人机验证".to_string(),
            EhError::Expunged(reason) => format!("作品已下架：{reason}"),
            EhError::CopyrightClaim(owner) => format!("版权申诉下架：{owner}"),
            EhError::NotFound => "页面或作品不存在".to_string(),
            EhError::ImageLimitReached => "已达到站点图片浏览上限".to_string(),
            EhError::IpBanned(interval) => format!("IP 被暂时封禁：{interval}"),
            EhError::ParseFailed(what) => format!("页面解析失败：{what}"),
            EhError::HttpStatus(code) => format!("站点返回 HTTP {code}"),
            EhError::Cancelled => "已取消".to_string(),
            EhError::Unknown(what) => format!("未知错误：{what}"),
        }
    }
}
