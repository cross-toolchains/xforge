//! Cross-platform toolchain orchestration, compiler family detection, artifact
//! manifests, post-processing, and CAS-cached C/C++ library compilation for `xforge`.

pub mod artifact;
pub mod compile;
pub mod compiler;
pub mod postprocess;
pub mod target;
pub mod toolchain;

pub use xcompiler;
pub use xsysroot;
pub use xtarget;

pub use artifact::{
    ArtifactKind, BuildArtifact, render_artifact_manifest_json, write_artifact_manifest,
};
pub use compile::{CLibOutput, CLibRequest, build_c_library};
pub use compiler::{CompilerFamily, detect_compiler_family};
pub use postprocess::{
    FatArchEntry, PostProcessOptions, find_sibling_pdb, merge_macho_universal,
    merge_macho_universal_bytes, parse_macho_fat_header, postprocess_artifacts,
};
pub use target::{TargetEnv, TargetOs, TargetSpec};
pub use toolchain::{
    ToolchainEnv, ToolchainOptions, cache_root, prepare_toolchain, render_cmake_toolchain,
    render_meson_cross_file, write_cmake_toolchain_file, write_meson_cross_file,
};
