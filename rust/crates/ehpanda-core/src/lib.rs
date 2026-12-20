//! Cross-platform EhPanda core: models, parsers, URL builders and the
//! E-Hentai/ExHentai HTTP client.  Nothing in this crate depends on a UI.

pub mod client;
pub mod cookies;
pub mod error;
pub mod filter;
pub mod models;
pub mod parser;
pub mod urls;

pub use client::EhClient;
pub use error::EhError;
pub use filter::Filter;
pub use models::*;
pub use urls::GalleryInput;
