//! Rust build backend for `xforge`.
//!
//! Provides the two-phase `forge.rs` DAG runner, `cargo build` cross-compilation
//! orchestrator, and pure-`std` incremental file watcher.

pub mod dag;
pub mod runner;
pub mod watch;

pub use dag::run_forge_script;
pub use runner::{BuildRequest, run_build};
pub use watch::watch_loop;
