//! Content-addressed caching and dependency file parsing for `rsforge`.
//!
//! Zero external crate dependencies (`std`-only).

pub mod cas;
pub mod depfile;

pub use cas::{CasStore, Sha256, sha256_bytes, sha256_file};
pub use depfile::{parse_depfile, parse_depfile_str};
