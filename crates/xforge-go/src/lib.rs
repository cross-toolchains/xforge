//! Go/CGO cross-compilation backend for `xforge`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;

use xforge_cc::{TargetSpec, ToolchainOptions, prepare_toolchain};

/// Request for cross-building a Go (CGO) project across one or more targets.
#[derive(Debug, Clone)]
pub struct GoBuildRequest {
    pub project_dir: PathBuf,
    pub targets: Vec<TargetSpec>,
    pub output: Option<PathBuf>,
    pub toolchain_opts: ToolchainOptions,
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

/// Runs `go build` with CGO cross-compilation environment variables injected for every target.
pub fn run_go_build(req: &GoBuildRequest) -> Result<(), String> {
    if req.targets.is_empty() {
        return Err("no targets specified for `xforge go` (pass `-t <TRIPLE>`)".to_string());
    }

    for target in &req.targets {
        eprintln!("\n[xforge:go] === target: {target} ===");
        let tc = prepare_toolchain(target, &req.toolchain_opts)?;
        eprintln!("[xforge:go] toolchain: {}", tc.summary);

        let env_vars = tc.generic_vars(target);
        let mut cmd = Command::new("go");
        cmd.current_dir(&req.project_dir).arg("build");

        if let Some(out) = &req.output {
            let out_path = if req.targets.len() > 1 {
                let name = out
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_else(|| "app".to_string());
                let suffix = if target.os == xforge_cc::TargetOs::Windows && !name.ends_with(".exe")
                {
                    ".exe"
                } else {
                    ""
                };
                out.with_file_name(format!("{target}-{name}{suffix}"))
            } else {
                out.clone()
            };
            cmd.arg("-o").arg(out_path);
        }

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
        eprintln!("[xforge:go] ok: {target}");
    }

    Ok(())
}
