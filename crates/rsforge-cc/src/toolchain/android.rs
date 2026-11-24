//! Android NDK discovery and LLVM cross-compiler wiring.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::{ToolchainEnv, ToolchainOptions, cache_root, find_in_path_or_tools, find_llvm_tool};
use crate::target::TargetSpec;

const ANDROID_API_LEVEL: u32 = 24;

pub(super) fn prepare_android(target: &TargetSpec, opts: &ToolchainOptions) -> Result<ToolchainEnv, String> {
    if let Ok(ndk) = find_android_ndk(opts) {
        return prepare_from_full_ndk(target, &ndk);
    }

    let xdroid_dir = resolve_xdroid_sysroot(opts)?;
    let prefix = target.android_clang_triple()?;
    let bin = xdroid_dir.join("bin");
    let cc = bin.join(format!("{prefix}{ANDROID_API_LEVEL}-clang"));
    let cxx = bin.join(format!("{prefix}{ANDROID_API_LEVEL}-clang++"));
    let ar = find_llvm_tool("llvm-ar", opts)?;

    for tool in [&cc, &cxx] {
        if !tool.is_file() {
            return Err(format!("missing xdroid compiler shim: {}", tool.display()));
        }
    }

    let lower = target.env_lower();
    let upper = target.env_upper();
    let mut vars = BTreeMap::new();
    vars.insert(format!("CC_{lower}"), cc.display().to_string());
    vars.insert(format!("CXX_{lower}"), cxx.display().to_string());
    vars.insert(format!("AR_{lower}"), ar.display().to_string());
    vars.insert(
        format!("CARGO_TARGET_{upper}_LINKER"),
        cc.display().to_string(),
    );

    Ok(ToolchainEnv {
        vars,
        summary: format!(
            "xdroid sysroot ({}, API {ANDROID_API_LEVEL}) for {target}",
            xdroid_dir.display()
        ),
    })
}

fn prepare_from_full_ndk(target: &TargetSpec, ndk: &Path) -> Result<ToolchainEnv, String> {
    let prebuilt = find_ndk_prebuilt_bin(ndk)?;
    let prefix = target.android_clang_triple()?;

    let ext = if cfg!(windows) { ".cmd" } else { "" };
    let exe_ext = if cfg!(windows) { ".exe" } else { "" };
    let cc = prebuilt.join(format!("{prefix}{ANDROID_API_LEVEL}-clang{ext}"));
    let cxx = prebuilt.join(format!("{prefix}{ANDROID_API_LEVEL}-clang++{ext}"));
    let ar = prebuilt.join(format!("llvm-ar{exe_ext}"));
    let ranlib = prebuilt.join(format!("llvm-ranlib{exe_ext}"));

    for bin in [&cc, &cxx, &ar] {
        if !bin.is_file() {
            return Err(format!("missing Android NDK tool: {}", bin.display()));
        }
    }

    let lower = target.env_lower();
    let upper = target.env_upper();
    let mut vars = BTreeMap::new();
    vars.insert(format!("CC_{lower}"), cc.display().to_string());
    vars.insert(format!("CXX_{lower}"), cxx.display().to_string());
    vars.insert(format!("AR_{lower}"), ar.display().to_string());
    if ranlib.is_file() {
        vars.insert(format!("RANLIB_{lower}"), ranlib.display().to_string());
    }
    vars.insert(
        format!("CARGO_TARGET_{upper}_LINKER"),
        cc.display().to_string(),
    );
    vars.insert("ANDROID_NDK_HOME".to_string(), ndk.display().to_string());

    Ok(ToolchainEnv {
        vars,
        summary: format!(
            "Android NDK ({}, API {ANDROID_API_LEVEL}) for {target}",
            ndk.file_name().and_then(|s| s.to_str()).unwrap_or("ndk")
        ),
    })
}

fn resolve_xdroid_sysroot(opts: &ToolchainOptions) -> Result<PathBuf, String> {
    let default_dir = cache_root().join("sysroots").join("android");
    if default_dir.join("sysroot").is_dir() && default_dir.join("bin").is_dir() {
        return Ok(default_dir);
    }

    let accepted = opts.accept_android_license
        || matches!(
            env::var("RSFORGE_ACCEPT_ANDROID_LICENSE").as_deref(),
            Ok("1") | Ok("true") | Ok("yes")
        );
    if !accepted {
        return Err(format!(
            "Android NDK not found. Pass --android-ndk <PATH>, set ANDROID_NDK_HOME, or re-run with `--accept-android-license` to fetch via xdroid into {}",
            default_dir.display()
        ));
    }

    let Some(xdroid) = find_in_path_or_tools("xdroid") else {
        return Err(
            "xdroid not found in PATH or ~/.cache/rsforge/tools/bin; install xdroid or pass --android-ndk <PATH>"
                .to_string(),
        );
    };

    eprintln!(
        "[rsforge] fetching Android NDK sysroot into {} via xdroid...",
        default_dir.display()
    );
    let status = Command::new(&xdroid)
        .args(["splat", "--accept-license", "--api", &ANDROID_API_LEVEL.to_string(), "--output"])
        .arg(&default_dir)
        .status()
        .map_err(|e| format!("failed to run xdroid: {e}"))?;
    if status.success() && default_dir.join("sysroot").is_dir() {
        Ok(default_dir)
    } else {
        Err("xdroid splat failed while fetching Android sysroot".to_string())
    }
}

pub(super) fn find_android_ndk(opts: &ToolchainOptions) -> Result<PathBuf, String> {
    if let Some(p) = &opts.android_ndk {
        if p.is_dir() {
            return Ok(p.clone());
        }
        return Err(format!("specified --android-ndk does not exist: {}", p.display()));
    }

    for var in ["ANDROID_NDK_HOME", "ANDROID_NDK_ROOT", "NDK_HOME"] {
        if let Ok(val) = env::var(var) {
            let p = PathBuf::from(val);
            if p.is_dir() {
                return Ok(p);
            }
        }
    }

    let home = env::var("HOME")
        .or_else(|_| env::var("USERPROFILE"))
        .unwrap_or_else(|_| ".".to_string());
    let candidates = [
        PathBuf::from(&home).join("Library/Android/sdk/ndk"),
        PathBuf::from(&home).join("Android/Sdk/ndk"),
        PathBuf::from(&home).join("AppData/Local/Android/Sdk/ndk"),
    ];

    for ndk_root in candidates {
        if ndk_root.is_dir() {
            let mut versions: Vec<PathBuf> = fs::read_dir(&ndk_root)
                .map_err(|e| format!("failed to read {}: {e}", ndk_root.display()))?
                .filter_map(|e| e.ok().map(|entry| entry.path()))
                .filter(|p| p.is_dir())
                .collect();
            versions.sort();
            if let Some(latest) = versions.pop() {
                return Ok(latest);
            }
        }
    }

    Err("Android NDK not found (pass --android-ndk <PATH> or set ANDROID_NDK_HOME)".to_string())
}

pub(super) fn find_ndk_prebuilt_bin(ndk: &Path) -> Result<PathBuf, String> {
    let prebuilt = ndk.join("toolchains").join("llvm").join("prebuilt");
    for host in ["darwin-arm64", "darwin-x86_64", "linux-x86_64", "windows-x86_64"] {
        let bin = prebuilt.join(host).join("bin");
        if bin.is_dir() {
            return Ok(bin);
        }
    }
    Err(format!(
        "no llvm prebuilt bin directory found under {}",
        prebuilt.display()
    ))
}
