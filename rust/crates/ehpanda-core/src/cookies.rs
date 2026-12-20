use std::path::Path;
use std::sync::Arc;

use reqwest::cookie::{CookieStore as _, Jar};
use url::Url;

use crate::error::EhError;
use crate::models::GalleryHost;

/// Shared cookie jar.  Cookie values are never logged or serialized by this
/// crate; only the request client and the login flow touch them.
#[derive(Clone, Default)]
pub struct CookieStore {
    jar: Arc<Jar>,
}

impl CookieStore {
    pub fn new() -> Self {
        Self {
            jar: Arc::new(Jar::default()),
        }
    }

    pub fn provider(&self) -> Arc<Jar> {
        self.jar.clone()
    }

    pub fn jar(&self) -> Arc<Jar> {
        self.jar.clone()
    }

    /// Adds a raw `Cookie` header value for every domain that matches `host`.
    /// Multiple pairs separated by `;` are accepted.
    pub fn add_raw_cookie_header(&self, host: GalleryHost, header: &str) {
        for kv in header.split(';') {
            let Some((name, value)) = kv.trim().split_once('=') else {
                continue;
            };
            let name = name.trim();
            let value = value.trim();
            if name.is_empty() {
                continue;
            }
            for domain in host.cookie_hosts() {
                for base in [format!("https://{domain}/"), format!("http://{domain}/")] {
                    if let Ok(url) = Url::parse(&base) {
                        let cookie = format!("{name}={value}; Domain={domain}; Path=/; Secure");
                        self.jar.add_cookie_str(&cookie, &url);
                    }
                }
            }
        }
    }

    /// Adds one cookie to a specific domain (used for `igneous` and forum
    /// credentials copied to ExHentai).
    pub fn add_cookie(&self, domain: &str, name: &str, value: &str, secure: bool) {
        let base = if secure {
            format!("https://{domain}/")
        } else {
            format!("http://{domain}/")
        };
        let Ok(url) = Url::parse(&base) else {
            return;
        };
        let mut cookie = format!("{name}={value}; Domain={domain}; Path=/");
        if secure {
            cookie.push_str("; Secure");
        }
        self.jar.add_cookie_str(&cookie, &url);
    }

    /// Returns the `Cookie` header value the jar would send to `url`.
    pub fn header_for(&self, url: &Url) -> Option<String> {
        self.jar
            .cookies(url)
            .map(|value| value.to_str().unwrap_or_default().to_string())
            .filter(|value| !value.is_empty())
    }

    /// Copies all cookies visible for the forum/login URL onto ExHentai so a
    /// fresh forum login authenticates image-page requests too.
    pub fn copy_auth_to_exhentai(&self) {
        let Ok(forum) = Url::parse("https://forums.e-hentai.org/index.php") else {
            return;
        };
        let Some(header) = self.header_for(&forum) else {
            return;
        };
        for kv in header.split(';') {
            let Some((name, value)) = kv.trim().split_once('=') else {
                continue;
            };
            if name.is_empty() || value.is_empty() {
                continue;
            }
            self.add_cookie("exhentai.org", name, value, true);
            self.add_cookie("s.exhentai.org", name, value, true);
            self.add_cookie("e-hentai.org", name, value, true);
        }
    }

    /// Loads a Netscape `cookies.txt` export (the format most browsers and
    /// extensions emit).  `#HttpOnly_` prefixes are handled; other comment
    /// lines are skipped.
    pub fn load_netscape_file(&self, path: &Path) -> Result<usize, EhError> {
        let content = std::fs::read_to_string(path)
            .map_err(|e| EhError::Unknown(format!("cookies file: {e}")))?;
        Ok(self.load_netscape_str(&content))
    }

    pub fn load_netscape_str(&self, content: &str) -> usize {
        let mut loaded = 0usize;
        for raw_line in content.lines() {
            let mut line = raw_line.trim();
            if line.is_empty() {
                continue;
            }
            if let Some(rest) = line.strip_prefix("#HttpOnly_") {
                line = rest;
            } else if line.starts_with('#') {
                continue;
            }
            let fields: Vec<&str> = line.split('\t').collect();
            if fields.len() < 7 {
                continue;
            }
            let domain = fields[0].trim_start_matches('.');
            let path = fields[2];
            let secure = fields[3].eq_ignore_ascii_case("TRUE");
            let name = fields[5].trim();
            let value = fields[6].trim();
            if domain.is_empty() || name.is_empty() {
                continue;
            }
            let base = if secure {
                format!("https://{domain}/")
            } else {
                format!("http://{domain}/")
            };
            let Ok(url) = Url::parse(&base) else {
                continue;
            };
            let mut cookie = format!("{name}={value}; Domain={domain}; Path={path}");
            if secure {
                cookie.push_str("; Secure");
            }
            self.jar.add_cookie_str(&cookie, &url);
            loaded += 1;
        }
        loaded
    }
}
