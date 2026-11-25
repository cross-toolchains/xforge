//! Go/CGO cross-compilation backend for `xforge`.

use std::collections::BTreeMap;

use xforge_cc::{TargetSpec, ToolchainOptions, prepare_toolchain};

/// Prepares the C cross-compiler environment (`CC` / `CXX` / flags) for CGO builds.
pub fn prepare_cgo_env(
    target: &TargetSpec,
    opts: &ToolchainOptions,
) -> Result<BTreeMap<String, String>, String> {
    let tc = prepare_toolchain(target, opts)?;
    Ok(tc.vars)
}
