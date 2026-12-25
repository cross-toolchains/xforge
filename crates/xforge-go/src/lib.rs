//! Go/CGO cross-compilation backend for `xforge`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;

use xforge_cc::{
    ArtifactKind, BuildArtifact, PostProcessOptions, TargetSpec, ToolchainOptions,
    postprocess_artifacts, prepare_toolchain,
};

/// Request for cross-building a Go (CGO) project across one or more targets.
#[derive(Debug, Clone)]
pub struct GoBuildRequest {
    pub project_dir: PathBuf,
    pub targets: Vec<TargetSpec>,
    pub output: Option<PathBuf>,
    pub toolchain_opts: ToolchainOptions,
    pub postprocess: PostProcessOptions,
    pub extra_go_args: Vec<String>,
}

/// Prepares the full CGO environment (`GOOS`, `GOARCH`, `CGO_ENABLED=1`, `CC`, `CXX`, `SDKROOT`)
/// for `target`.
pub fn prepare_cgo_env(
    target: &TargetSpec,
    opts: &ToolchainOptions,
) -> Result<BTreeMap<String, String>, String> {
    let tc = prepare_toolchain(target, opts)?;
    Ok(tc.generic_vars(target))
}

/// Runs `go build` with CGO cross-compilation environment variables injected for every target,
/// returning standardized [`BuildArtifact`] records.
pub fn run_go_build(req: &GoBuildRequest) -> Result<Vec<BuildArtifact>, String> {
    if req.targets.is_empty() {
        return Err("no targets specified for `xforge go` (pass `-t <TRIPLE>`)".to_string());
    }

    let kind = detect_go_artifact_kind(&req.extra_go_args);
    let mut artifacts = Vec::new();
    let mut tool_dirs = Vec::new();

    for target in &req.targets {
        eprintln!("\n[xforge:go] === target: {target} ===");
        let tc = prepare_toolchain(target, &req.toolchain_opts)?;
        eprintln!("[xforge:go] toolchain: {}", tc.summary);
        if let Some(dir) = &tc.llvm_bin_dir
            && !tool_dirs.contains(dir)
        {
            tool_dirs.push(dir.clone());
        }

        let env_vars = tc.generic_vars(target);
        let mut cmd = Command::new("go");
        cmd.current_dir(&req.project_dir).arg("build");

        let resolved_out = if let Some(out) = &req.output {
            let out_path = if req.targets.len() > 1 {
                let name = out
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| "app".to_string());
                let suffix = target.exe_suffix();
                let need_suffix = kind == ArtifactKind::Executable
                    && !suffix.is_empty()
                    && !name.ends_with(suffix);
                let final_name = if need_suffix {
                    format!("{target}-{name}{suffix}")
                } else {
                    format!("{target}-{name}")
                };
                out.with_file_name(final_name)
            } else {
                out.clone()
            };
            cmd.arg("-o").arg(&out_path);
            if out_path.is_absolute() {
                out_path
            } else {
                req.project_dir.join(out_path)
            }
        } else {
            let dir_name = req
                .project_dir
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "app".to_string());
            let suffix = match kind {
                ArtifactKind::Executable => target.exe_suffix(),
                ArtifactKind::DynamicLib => target.dylib_suffix(),
                ArtifactKind::StaticLib => target.staticlib_suffix(),
                ArtifactKind::DebugSymbols => "",
            };
            req.project_dir.join(format!("{dir_name}{suffix}"))
        };

        for arg in &req.extra_go_args {
            cmd.arg(arg);
        }
        for (k, v) in env_vars {
            cmd.env(k, v);
        }

        let status = cmd
            .status()
            .map_err(|e| format!("failed to launch `go build`: {e}"))?;
        if !status.success() {
            return Err(format!(
                "go build failed for `{target}` (exit code: {:?})",
                status.code()
            ));
        }

        if resolved_out.is_file() {
            artifacts.push(BuildArtifact::new(target.to_xtarget(), kind, resolved_out));
        }
        eprintln!("[xforge:go] ok: {target}");
    }

    postprocess_artifacts(&mut artifacts, req.postprocess, &tool_dirs)?;
    Ok(artifacts)
}

fn detect_go_artifact_kind(extra_args: &[String]) -> ArtifactKind {
    for (idx, arg) in extra_args.iter().enumerate() {
        let mode = arg.strip_prefix("-buildmode=").or_else(|| {
            if arg == "-buildmode" {
                extra_args.get(idx + 1).map(String::as_str)
            } else {
                None
            }
        });
        if let Some(m) = mode {
            return match m {
                "c-shared" | "shared" | "plugin" => ArtifactKind::DynamicLib,
                "c-archive" | "archive" => ArtifactKind::StaticLib,
                _ => ArtifactKind::Executable,
            };
        }
    }
    ArtifactKind::Executable
}
