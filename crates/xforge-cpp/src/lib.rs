//! C/C++ build backend for `xforge`.
//!
//! Provides:
//! - Direct CAS-cached parallel C/C++ static library compilation (`build_c_library`),
//! - Zero-config CMake cross-compilation (`run_cmake_build`) via generated
//!   `toolchain.cmake` files backed by `xcompiler` + `xsysroot`.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use xforge_cc::{
    ArtifactKind, BuildArtifact, PostProcessOptions, TargetSpec, ToolchainOptions,
    find_sibling_pdb, postprocess_artifacts, prepare_toolchain, write_cmake_toolchain_file,
};
pub use xforge_cc::{CLibOutput, CLibRequest, build_c_library};

/// Request for cross-building a CMake project across one or more targets.
#[derive(Debug, Clone)]
pub struct CMakeRequest {
    pub project_dir: PathBuf,
    pub build_root: PathBuf,
    pub targets: Vec<TargetSpec>,
    pub release: bool,
    pub generator: Option<String>,
    pub toolchain_opts: ToolchainOptions,
    pub postprocess: PostProcessOptions,
    pub extra_cmake_args: Vec<String>,
}

/// Configures and builds a CMake project for every target in `req.targets`,
/// returning standardized [`BuildArtifact`] records.
pub fn run_cmake_build(req: &CMakeRequest) -> Result<Vec<BuildArtifact>, String> {
    if req.targets.is_empty() {
        return Err("no targets specified for `xforge cmake` (pass `-t <TRIPLE>`)".to_string());
    }

    let build_type = if req.release { "Release" } else { "Debug" };
    let mut artifacts = Vec::new();
    let mut tool_dirs = Vec::new();

    for target in &req.targets {
        eprintln!("\n[xforge:cmake] === target: {target} ===");
        let tc = prepare_toolchain(target, &req.toolchain_opts)?;
        eprintln!("[xforge:cmake] toolchain: {}", tc.summary);
        if let Some(dir) = &tc.llvm_bin_dir
            && !tool_dirs.contains(dir)
        {
            tool_dirs.push(dir.clone());
        }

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
            .arg(build_type)
            .arg("--parallel");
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

        let mut found = collect_cmake_artifacts(&build_dir, target);
        artifacts.append(&mut found);
        eprintln!("[xforge:cmake] ok: {target} -> {}", build_dir.display());
    }

    postprocess_artifacts(&mut artifacts, req.postprocess, &tool_dirs)?;
    Ok(artifacts)
}

fn collect_cmake_artifacts(build_dir: &Path, target: &TargetSpec) -> Vec<BuildArtifact> {
    let mut out = Vec::new();
    let xtarget = target.to_xtarget();
    scan_dir(build_dir, target, &xtarget, &mut out);
    out.sort_by(|a, b| a.path.cmp(&b.path));
    out
}

fn scan_dir(
    dir: &Path,
    spec: &TargetSpec,
    target: &xforge_cc::xtarget::Target,
    out: &mut Vec<BuildArtifact>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if ft.is_dir() {
            if name_str == "CMakeFiles" || name_str.starts_with('.') {
                continue;
            }
            scan_dir(&path, spec, target, out);
            continue;
        }
        if !ft.is_file() {
            continue;
        }
        if let Some(kind) = classify_cmake_output(&path, &name_str, spec) {
            let debug_symbols =
                if matches!(kind, ArtifactKind::Executable | ArtifactKind::DynamicLib)
                    && target.is_windows_msvc()
                {
                    find_sibling_pdb(&path)
                } else {
                    None
                };
            out.push(BuildArtifact {
                target: target.clone(),
                kind,
                path,
                debug_symbols,
            });
        }
    }
}

fn classify_cmake_output(path: &Path, name: &str, spec: &TargetSpec) -> Option<ArtifactKind> {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".cmake")
        || lower.ends_with(".txt")
        || lower.ends_with(".json")
        || lower.ends_with(".o")
        || lower.ends_with(".obj")
        || lower.ends_with(".d")
        || lower.ends_with(".pdb")
        || lower.ends_with(".ilk")
        || lower.ends_with(".exp")
        || lower.ends_with(".debug")
        || lower == "makefile"
        || lower == "build.ninja"
    {
        return None;
    }

    let dylib_ext = spec.dylib_suffix();
    if lower.ends_with(dylib_ext) || (dylib_ext == ".so" && lower.contains(".so.")) {
        return Some(ArtifactKind::DynamicLib);
    }
    if lower.ends_with(spec.staticlib_suffix()) {
        return Some(ArtifactKind::StaticLib);
    }
    let exe_ext = spec.exe_suffix();
    if !exe_ext.is_empty() {
        if lower.ends_with(exe_ext) {
            return Some(ArtifactKind::Executable);
        }
        return None;
    }

    // Unix executable without extension: check executable permission bit.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = fs::metadata(path)
            && meta.permissions().mode() & 0o111 != 0
        {
            return Some(ArtifactKind::Executable);
        }
    }
    let _ = path;
    None
}
