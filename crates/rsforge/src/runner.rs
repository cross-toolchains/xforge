//! Build execution orchestrator.
//!
//! Dispatches to a cached `forge.rs` Build Runner when present, or executes `cargo build`
//! directly with target-specific toolchain environment variables injected.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::dag::run_forge_script;
use crate::target::TargetSpec;
use crate::toolchain::{ToolchainOptions, prepare_toolchain};

pub struct BuildRequest {
    pub project_dir: PathBuf,
    pub targets: Vec<TargetSpec>,
    pub release: bool,
    pub no_script: bool,
    pub toolchain_opts: ToolchainOptions,
    pub extra_cargo_args: Vec<String>,
}

pub fn run_build(req: &BuildRequest) -> Result<(), String> {
    let cargo = resolve_cargo_bin();
    let rustc = resolve_rustc_bin(&cargo);

    // If `<project_dir>/forge.rs` exists and we are not already inside a script-invoked CargoStep,
    // compile (cached) and execute the two-phase Configure -> Make Build Runner.
    if !req.no_script && req.project_dir.join("forge.rs").is_file() {
        let rsforge_bin = env::current_exe()
            .map_err(|e| format!("failed to resolve rsforge binary path: {e}"))?;
        let raw_targets: Vec<String> = req.targets.iter().map(|t| t.to_string()).collect();
        return run_forge_script(
            &req.project_dir,
            &rustc,
            &rsforge_bin,
            &raw_targets,
            req.release,
        );
    }

    let targets = if req.targets.is_empty() {
        vec![TargetSpec::parse(&host_triple(&rustc)?)]
    } else {
        req.targets.clone()
    };

    for target in &targets {
        eprintln!("\n[rsforge] === target: {target} ===");
        let tc = prepare_toolchain(target, &req.toolchain_opts)?;
        eprintln!("[rsforge] toolchain: {}", tc.summary);

        let mut cmd = Command::new(&cargo);
        cmd.current_dir(&req.project_dir)
            .arg("build")
            .arg("--target")
            .arg(&target.cargo_triple);

        if req.release {
            cmd.arg("--release");
        }
        for arg in &req.extra_cargo_args {
            cmd.arg(arg);
        }
        for (k, v) in &tc.vars {
            cmd.env(k, v);
        }

        let status = cmd
            .status()
            .map_err(|e| format!("failed to launch `{}`: {e}", cargo.display()))?;
        if !status.success() {
            return Err(format!(
                "cargo build failed for target `{target}` (exit code: {:?})",
                status.code()
            ));
        }
        eprintln!("[rsforge] ok: {target}");
    }

    Ok(())
}

fn resolve_cargo_bin() -> PathBuf {
    let bin = if cfg!(windows) { "cargo.exe" } else { "cargo" };
    if let Ok(home) = env::var("HOME").or_else(|_| env::var("USERPROFILE")) {
        let rustup_cargo = Path::new(&home).join(".cargo").join("bin").join(bin);
        if rustup_cargo.is_file() {
            return rustup_cargo;
        }
    }
    PathBuf::from(bin)
}

fn resolve_rustc_bin(cargo: &Path) -> PathBuf {
    let bin = if cfg!(windows) { "rustc.exe" } else { "rustc" };
    cargo
        .parent()
        .map(|p| p.join(bin))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from(bin))
}

fn host_triple(rustc: &Path) -> Result<String, String> {
    let out = Command::new(rustc)
        .arg("-vV")
        .output()
        .map_err(|e| format!("failed to run rustc -vV: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        if let Some(host) = line.strip_prefix("host: ") {
            return Ok(host.trim().to_string());
        }
    }
    Err("unable to determine host triple from `rustc -vV`".to_string())
}
