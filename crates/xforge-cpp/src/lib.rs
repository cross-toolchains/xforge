//! C/C++ build backend for `xforge`.
//!
//! Exposes CAS-cached parallel C/C++ static library compilation and
//! `compile_commands.json` generation backed by `xforge-cc`.

pub use xforge_cc::{CLibOutput, CLibRequest, build_c_library};
