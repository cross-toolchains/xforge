//! Android NDK discovery and LLVM cross-compiler wiring.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use super::{ToolchainEnv, ToolchainOptions};
use crate::target::TargetSpec;

const ANDROID_API_LEVEL: u32 = 24;

pub(super) fn prepare_android(target: &TargetSpec, opts: &ToolchainOptions) -> Result<ToolchainEnv, String> {
    let ndk = find_android_ndk(opts)?;
    let prebuilt = find_ndk_prebuilt_bin(&ndk)?;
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
