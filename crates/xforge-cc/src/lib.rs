//! Cross-platform toolchain orchestration, compiler family detection, multicall
//! proxying, and CAS-cached C/C++ library compilation for `xforge`.

pub mod compile;
pub mod compiler;
pub mod proxy;
pub mod target;
pub mod toolchain;

pub use xcompiler;
pub use xsysroot;
pub use xtarget;

pub use compile::{CLibOutput, CLibRequest, build_c_library};
pub use compiler::{CompilerFamily, detect_compiler_family};
pub use target::{TargetEnv, TargetOs, TargetSpec};
pub use toolchain::{
    ToolchainEnv, ToolchainOptions, cache_root, prepare_toolchain, render_cmake_toolchain,
    render_meson_cross_file, write_cmake_toolchain_file, write_meson_cross_file,
};
