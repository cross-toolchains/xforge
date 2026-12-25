//! `xforge` — A deterministic, programmable build system and hermetic
//! cross-compilation engine.
//!
//! This facade crate re-exports the core `xforge` building blocks and
//! feature-gated language backends (`rust`, `cpp`, `go`).

pub use xforge_cache as cache;
pub use xforge_cc as cc;

#[cfg(feature = "cli")]
pub mod cli;

#[cfg(feature = "rust")]
pub use xforge_rs as rust;

#[cfg(feature = "cpp")]
pub use xforge_cpp as cpp;

#[cfg(feature = "go")]
pub use xforge_go as go;
