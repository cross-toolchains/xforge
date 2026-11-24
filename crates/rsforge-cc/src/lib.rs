//! Cross-platform toolchain discovery, compiler family detection, multicall
//! proxying, and CAS-cached C/C++ library compilation for `rsforge`.

pub mod compile;
pub mod compiler;
pub mod proxy;
pub mod target;
pub mod toolchain;

pub use compile::{CLibOutput, CLibRequest, build_c_library};
pub use compiler::{CompilerFamily, detect_compiler_family};
pub use target::{TargetEnv, TargetOs, TargetSpec};
pub use toolchain::{ToolchainEnv, ToolchainOptions, cache_root, prepare_toolchain};
