//! `bento serve webdav`: a local, read-only WebDAV view of the library (`design/cli.md` § WebDAV).
//!
//! Pure protocol logic lives in [`path`] (request paths, names, hrefs) and [`xml`] (PROPFIND and multistatus);
//! [`library`] reads the engine's local API and [`server`] is the axum front.

pub mod library;
pub mod path;
pub mod server;
pub mod xml;
