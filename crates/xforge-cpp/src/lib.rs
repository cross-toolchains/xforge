//! C/C++ build backend for `xforge`.
//!
//! Provides:
//! - Direct CAS-cached parallel C/C++ static library compilation (`build_c_library`),
//! - Zero-config CMake cross-compilation (`run_cmake_build`) via generated
//!   `toolchain.cmake` files backed by `xcompiler` + `xsysroot`.

use std::path::PathBuf;
use std::process::Command;

pub use xforge_cc::{CLibOutput, CLibRequest, build_c_library};
use xforge_cc::{TargetSpec, ToolchainOptions, prepare_toolchain, write_cmake_toolchain_file};

/// Request for cross-building a CMake project across one or more targets.
#[derive(Debug, Clone)]
pub struct CMakeRequest {
    pub project_dir: PathBuf,
    pub build_root: PathBuf,
    pub targets: Vec<TargetSpec>,
    pub release: bool,
    pub generator: Option<String>,
    pub toolchain_opts: ToolchainOptions,
    pub extra_cmake_args: Vec<String>,
}

/// Configures and builds a CMake project for every target in `req.targets`.
pub fn run_cmake_build(req: &CMakeRequest) -> Result<(), String> {
    if req.targets.is_empty() {
        return Err("no targets specified for `xforge cmake` (pass `-t <TRIPLE>`)".to_string());
    }

    let build_type = if req.release { "Release" } else { "Debug" };

    for target in &req.targets {
        eprintln!("\n[xforge:cmake] === target: {target} ===");
        let tc = prepare_toolchain(target, &req.toolchain_opts)?;
        eprintln!("[xforge:cmake] toolchain: {}", tc.summary);

        let build_dir = req.build_root.join(target.to_string());
        let toolchain_file = build_dir.join("xforge-toolchain.cmake");
        write_cmake_toolchain_file(target, &tc, &toolchain_file)?;

        let mut cfg_cmd = Command::new("cmake");
        cfg_cmd
            .arg("-S")
            .arg(&req.project_dir)
            .arg("-B")
            .arg(&build_dir)
            .arg(format!("-DCMAKE_BUILD_TYPE={build_type}"));

        if tc.cc.is_some() {
            cfg_cmd.arg(format!(
                "-DCMAKE_TOOLCHAIN_FILE={}",
                toolchain_file.display()
            ));
        }
        if let Some(generator) = &req.generator {
            cfg_cmd.arg("-G").arg(generator);
        }
        for arg in &req.extra_cmake_args {
            cfg_cmd.arg(arg);
        }
        for (k, v) in tc.generic_vars(target) {
            cfg_cmd.env(k, v);
        }

        let status = cfg_cmd
            .status()
            .map_err(|e| format!("failed to launch `cmake`: {e}"))?;
        if !status.success() {
            return Err(format!(
                "cmake configure failed for `{target}` (exit code: {:?})",
                status.code()
            ));
        }

        let mut build_cmd = Command::new("cmake");
        build_cmd
            .arg("--build")
            .arg(&build_dir)
            .arg("--config")
            .arg(build_type);
        for (k, v) in tc.generic_vars(target) {
            build_cmd.env(k, v);
        }

        let status = build_cmd
            .status()
            .map_err(|e| format!("failed to launch `cmake --build`: {e}"))?;
        if !status.success() {
            return Err(format!(
                "cmake build failed for `{target}` (exit code: {:?})",
                status.code()
            ));
        }
        eprintln!("[xforge:cmake] ok: {target} -> {}", build_dir.display());
    }

    Ok(())
}
