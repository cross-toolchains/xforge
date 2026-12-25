//! Rust build backend for `xforge`.
//!
//! Provides the two-phase `forge.rs` DAG runner, `cargo build` cross-compilation
//! orchestrator, and pure-`std` incremental file watcher.

pub mod dag;
pub mod runner;
pub mod watch;

pub use dag::run_forge_script;
pub use runner::{
    BuildRequest, CargoBatch, parse_cargo_json_artifacts, plan_cargo_batches, run_build,
};
pub use watch::watch_loop;
