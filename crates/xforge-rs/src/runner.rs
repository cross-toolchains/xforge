//! Build execution orchestrator.
//!
//! Dispatches to a cached `forge.rs` Build Runner when present, or executes `cargo build`
//! directly with target-specific toolchain environment variables injected.
//!
//! When multiple targets are requested and their target-scoped environment variables do
//! not conflict, `xforge` merges them into a single `cargo build --target A --target B ...`
//! invocation so host `build.rs` scripts and proc-macros are compiled only once.

use std::collections::{BTreeMap, HashSet};
use std::env;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value;

use crate::dag::run_forge_script;
use xforge_cc::{
    ArtifactKind, BuildArtifact, PostProcessOptions, TargetSpec, ToolchainEnv, ToolchainOptions,
    find_sibling_pdb, postprocess_artifacts, prepare_toolchain,
};

pub struct BuildRequest {
    pub project_dir: PathBuf,
    pub targets: Vec<TargetSpec>,
    pub release: bool,
    pub no_script: bool,
    pub toolchain_opts: ToolchainOptions,
    pub postprocess: PostProcessOptions,
    pub extra_cargo_args: Vec<String>,
}

/// A merged batch of non-conflicting targets that can be built in a single `cargo build` call.
#[derive(Debug, Clone)]
pub struct CargoBatch {
    pub targets: Vec<TargetSpec>,
    pub env_vars: BTreeMap<String, String>,
    pub tool_dirs: Vec<PathBuf>,
}

/// Groups prepared `(TargetSpec, ToolchainEnv)` pairs into minimal non-conflicting batches.
///
/// Two targets can share a `cargo build --target A --target B` invocation whenever:
/// 1. Their `cargo_triple` values are distinct (Cargo deduplicates identical `--target` flags), and
/// 2. No environment variable key in `tc.vars` maps to two different values.
pub fn plan_cargo_batches(prepared: Vec<(TargetSpec, ToolchainEnv)>) -> Vec<CargoBatch> {
    let mut batches: Vec<CargoBatch> = Vec::new();

    for (target, tc) in prepared {
        let mut placed = false;
        for batch in &mut batches {
            let dup_triple = batch
                .targets
                .iter()
                .any(|t| t.cargo_triple == target.cargo_triple);
            if dup_triple {
                continue;
            }
            let env_conflict = tc
                .vars
                .iter()
                .any(|(k, v)| batch.env_vars.get(k).is_some_and(|existing| existing != v));
            if env_conflict {
                continue;
            }

            batch.targets.push(target.clone());
            for (k, v) in &tc.vars {
                batch.env_vars.insert(k.clone(), v.clone());
            }
            if let Some(dir) = &tc.llvm_bin_dir
                && !batch.tool_dirs.contains(dir)
            {
                batch.tool_dirs.push(dir.clone());
            }
            placed = true;
            break;
        }

        if !placed {
            let mut tool_dirs = Vec::new();
            if let Some(dir) = tc.llvm_bin_dir {
                tool_dirs.push(dir);
            }
            batches.push(CargoBatch {
                targets: vec![target],
                env_vars: tc.vars,
                tool_dirs,
            });
        }
    }

    batches
}

pub fn run_build(req: &BuildRequest) -> Result<Vec<BuildArtifact>, String> {
    let cargo = resolve_cargo_bin();
    let rustc = resolve_rustc_bin(&cargo);

    // If `<project_dir>/forge.rs` exists and we are not already inside a script-invoked CargoStep,
    // compile (cached) and execute the two-phase Configure -> Make Build Runner.
    if !req.no_script && req.project_dir.join("forge.rs").is_file() {
        let xforge_bin =
            env::current_exe().map_err(|e| format!("failed to resolve xforge binary path: {e}"))?;
        let raw_targets: Vec<String> = req.targets.iter().map(|t| t.to_string()).collect();
        run_forge_script(
            &req.project_dir,
            &rustc,
            &xforge_bin,
            &raw_targets,
            req.release,
            &req.toolchain_opts,
        )?;
        return Ok(Vec::new());
    }

    let targets = if req.targets.is_empty() {
        vec![TargetSpec::parse(&host_triple(&rustc)?)]
    } else {
        req.targets.clone()
    };

    let mut prepared = Vec::with_capacity(targets.len());
    for target in targets {
        let tc = prepare_toolchain(&target, &req.toolchain_opts)?;
        eprintln!("[xforge] target `{target}` -> toolchain: {}", tc.summary);
        prepared.push((target, tc));
    }

    let batches = plan_cargo_batches(prepared);
    let user_specified_msg_format = req
        .extra_cargo_args
        .iter()
        .any(|a| a == "--message-format" || a.starts_with("--message-format="));

    let mut all_artifacts = Vec::new();
    let mut all_tool_dirs = Vec::new();

    for batch in &batches {
        let label = batch
            .targets
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ");
        eprintln!("\n[xforge] === building: {label} ===");

        let mut cmd = Command::new(&cargo);
        cmd.current_dir(&req.project_dir).arg("build");
        for target in &batch.targets {
            cmd.arg("--target").arg(&target.cargo_triple);
        }
        if req.release {
            cmd.arg("--release");
        }
        if !user_specified_msg_format {
            cmd.arg("--message-format=json-render-diagnostics");
        }
        for arg in &req.extra_cargo_args {
            cmd.arg(arg);
        }
        for (k, v) in &batch.env_vars {
            cmd.env(k, v);
        }

        if user_specified_msg_format {
            let status = cmd
                .status()
                .map_err(|e| format!("failed to launch `{}`: {e}", cargo.display()))?;
            if !status.success() {
                return Err(format!(
                    "cargo build failed for `{label}` (exit code: {:?})",
                    status.code()
                ));
            }
        } else {
            cmd.stdout(Stdio::piped()).stderr(Stdio::inherit());
            let mut child = cmd
                .spawn()
                .map_err(|e| format!("failed to launch `{}`: {e}", cargo.display()))?;

            let mut json_lines = String::new();
            if let Some(stdout) = child.stdout.take() {
                let reader = BufReader::new(stdout);
                for line in reader.lines() {
                    let line = line.map_err(|e| format!("failed reading cargo stdout: {e}"))?;
                    json_lines.push_str(&line);
                    json_lines.push('\n');
                }
            }

            let status = child
                .wait()
                .map_err(|e| format!("failed waiting for `{}`: {e}", cargo.display()))?;
            if !status.success() {
                return Err(format!(
                    "cargo build failed for `{label}` (exit code: {:?})",
                    status.code()
                ));
            }

            let mut parsed = parse_cargo_json_artifacts(&json_lines, &batch.targets);
            all_artifacts.append(&mut parsed);
        }

        for dir in &batch.tool_dirs {
            if !all_tool_dirs.contains(dir) {
                all_tool_dirs.push(dir.clone());
            }
        }
        eprintln!("[xforge] ok: {label}");
    }

    postprocess_artifacts(&mut all_artifacts, req.postprocess, &all_tool_dirs)?;
    Ok(all_artifacts)
}

/// Parses NDJSON lines emitted by `cargo build --message-format=json-render-diagnostics`
/// into structured [`BuildArtifact`] records.
pub fn parse_cargo_json_artifacts(
    ndjson: &str,
    batch_targets: &[TargetSpec],
) -> Vec<BuildArtifact> {
    let mut artifacts = Vec::new();
    let mut seen: HashSet<(String, ArtifactKind, PathBuf)> = HashSet::new();

    for line in ndjson.lines() {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if val.get("reason").and_then(Value::as_str) != Some("compiler-artifact") {
            continue;
        }

        let crate_types: Vec<&str> = val
            .get("target")
            .and_then(|t| t.get("crate_types"))
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();

        // Skip build scripts and proc-macros (always host-compiled).
        if crate_types.contains(&"proc-macro")
            || val
                .get("target")
                .and_then(|t| t.get("kind"))
                .and_then(Value::as_array)
                .is_some_and(|kinds| kinds.iter().any(|k| k.as_str() == Some("custom-build")))
        {
            continue;
        }

        // 1. Executable
        if let Some(exe) = val.get("executable").and_then(Value::as_str) {
            let path = PathBuf::from(exe);
            if let Some(spec) = match_target_for_path(&path, batch_targets) {
                let target = spec.to_xtarget();
                let key = (
                    target.as_str().to_string(),
                    ArtifactKind::Executable,
                    path.clone(),
                );
                if seen.insert(key) {
                    let debug_symbols = if target.is_windows_msvc() {
                        find_sibling_pdb(&path)
                    } else {
                        None
                    };
                    artifacts.push(BuildArtifact {
                        target,
                        kind: ArtifactKind::Executable,
                        path,
                        debug_symbols,
                    });
                }
            }
        }

        // 2. Dynamic / static libraries from `filenames`
        let is_dylib = crate_types.contains(&"cdylib") || crate_types.contains(&"dylib");
        let is_staticlib = crate_types.contains(&"staticlib");
        if !is_dylib && !is_staticlib {
            continue;
        }

        if let Some(filenames) = val.get("filenames").and_then(Value::as_array) {
            for fname in filenames.iter().filter_map(Value::as_str) {
                let path = PathBuf::from(fname);
                let Some(spec) = match_target_for_path(&path, batch_targets) else {
                    continue;
                };
                let fname_lower = fname.to_ascii_lowercase();
                let kind = if is_dylib && fname_lower.ends_with(spec.dylib_suffix()) {
                    Some(ArtifactKind::DynamicLib)
                } else if is_staticlib && fname_lower.ends_with(spec.staticlib_suffix()) {
                    Some(ArtifactKind::StaticLib)
                } else {
                    None
                };
                if let Some(kind) = kind {
                    let target = spec.to_xtarget();
                    let key = (target.as_str().to_string(), kind, path.clone());
                    if seen.insert(key) {
                        let debug_symbols =
                            if kind == ArtifactKind::DynamicLib && target.is_windows_msvc() {
                                find_sibling_pdb(&path)
                            } else {
                                None
                            };
                        artifacts.push(BuildArtifact {
                            target,
                            kind,
                            path,
                            debug_symbols,
                        });
                    }
                }
            }
        }
    }

    artifacts
}

fn match_target_for_path<'a>(
    path: &Path,
    batch_targets: &'a [TargetSpec],
) -> Option<&'a TargetSpec> {
    if batch_targets.is_empty() {
        return None;
    }
    let normalized = path.display().to_string().replace('\\', "/");
    for spec in batch_targets {
        let needle = format!("/{}/", spec.cargo_triple);
        if normalized.contains(&needle) {
            return Some(spec);
        }
    }
    if batch_targets.len() == 1 {
        return Some(&batch_targets[0]);
    }
    None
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

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_tc(target: &TargetSpec, cc: &str) -> ToolchainEnv {
        let mut vars = BTreeMap::new();
        vars.insert(format!("CC_{}", target.env_lower()), cc.to_string());
        vars.insert(
            format!("CARGO_TARGET_{}_LINKER", target.env_upper()),
            cc.to_string(),
        );
        ToolchainEnv {
            vars,
            ..ToolchainEnv::default()
        }
    }

    #[test]
    fn merges_non_conflicting_targets_into_single_cargo_batch() {
        let linux = TargetSpec::parse("x86_64-unknown-linux-gnu.2.31");
        let win = TargetSpec::parse("x86_64-pc-windows-msvc");
        let mac = TargetSpec::parse("aarch64-apple-darwin");

        let batches = plan_cargo_batches(vec![
            (linux.clone(), fake_tc(&linux, "/bin/linux-cc")),
            (win.clone(), fake_tc(&win, "/bin/win-cl")),
            (mac.clone(), fake_tc(&mac, "/bin/mac-cc")),
        ]);

        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].targets.len(), 3);
        assert_eq!(
            batches[0]
                .env_vars
                .get("CC_x86_64_unknown_linux_gnu")
                .map(String::as_str),
            Some("/bin/linux-cc")
        );
        assert_eq!(
            batches[0]
                .env_vars
                .get("CC_x86_64_pc_windows_msvc")
                .map(String::as_str),
            Some("/bin/win-cl")
        );
        assert_eq!(
            batches[0]
                .env_vars
                .get("CC_aarch64_apple_darwin")
                .map(String::as_str),
            Some("/bin/mac-cc")
        );
    }

    #[test]
    fn splits_conflicting_duplicate_cargo_triples_into_separate_batches() {
        let glibc217 = TargetSpec::parse("x86_64-unknown-linux-gnu.2.17");
        let glibc231 = TargetSpec::parse("x86_64-unknown-linux-gnu.2.31");

        let batches = plan_cargo_batches(vec![
            (glibc217.clone(), fake_tc(&glibc217, "/bin/glibc-2.17-cc")),
            (glibc231.clone(), fake_tc(&glibc231, "/bin/glibc-2.31-cc")),
        ]);

        assert_eq!(batches.len(), 2);
        assert_eq!(batches[0].targets.len(), 1);
        assert_eq!(batches[1].targets.len(), 1);
    }

    #[test]
    fn parses_cargo_json_executables_cdylibs_and_staticlibs() {
        let targets = vec![
            TargetSpec::parse("aarch64-unknown-linux-gnu"),
            TargetSpec::parse("x86_64-pc-windows-msvc"),
        ];
        let ndjson = r#"
{"reason":"compiler-artifact","target":{"kind":["custom-build"],"crate_types":["bin"]},"filenames":["/proj/target/debug/build/foo/build-script-build"],"executable":"/proj/target/debug/build/foo/build-script-build"}
{"reason":"compiler-artifact","target":{"kind":["bin"],"crate_types":["bin"]},"filenames":["/proj/target/aarch64-unknown-linux-gnu/release/demo"],"executable":"/proj/target/aarch64-unknown-linux-gnu/release/demo"}
{"reason":"compiler-artifact","target":{"kind":["cdylib","staticlib"],"crate_types":["cdylib","staticlib"]},"filenames":["/proj/target/aarch64-unknown-linux-gnu/release/libdemo.so","/proj/target/aarch64-unknown-linux-gnu/release/libdemo.a"],"executable":null}
{"reason":"compiler-artifact","target":{"kind":["bin"],"crate_types":["bin"]},"filenames":["/proj/target/x86_64-pc-windows-msvc/release/demo.exe"],"executable":"/proj/target/x86_64-pc-windows-msvc/release/demo.exe"}
{"reason":"build-finished","success":true}
"#;

        let artifacts = parse_cargo_json_artifacts(ndjson, &targets);
        assert_eq!(artifacts.len(), 4);
        assert_eq!(artifacts[0].kind, ArtifactKind::Executable);
        assert_eq!(artifacts[0].target.as_str(), "aarch64-unknown-linux-gnu");
        assert_eq!(artifacts[1].kind, ArtifactKind::DynamicLib);
        assert_eq!(artifacts[2].kind, ArtifactKind::StaticLib);
        assert_eq!(artifacts[3].kind, ArtifactKind::Executable);
        assert_eq!(artifacts[3].target.as_str(), "x86_64-pc-windows-msvc");
    }
}
