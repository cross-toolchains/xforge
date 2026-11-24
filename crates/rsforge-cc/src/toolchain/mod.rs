//! Target toolchain discovery, lazy bootstrapping, and environment injection.
//!
//! Dispatches to per-platform modules (`apple`, `android`, `windows`, `linux`)
//! and provides shared cache, archive extraction, and LLVM lookup helpers.

mod android;
mod apple;
mod linux;
mod windows;

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::target::{TargetEnv, TargetOs, TargetSpec};

#[derive(Debug, Default)]
pub struct ToolchainEnv {
    pub vars: BTreeMap<String, String>,
    pub summary: String,
}

#[derive(Debug, Default, Clone)]
pub struct ToolchainOptions {
    pub apple_sdk: Option<PathBuf>,
    pub msvc_sdk: Option<PathBuf>,
    pub android_ndk: Option<PathBuf>,
    pub sysroot: Option<PathBuf>,
    pub accept_ms_license: bool,
    pub accept_apple_license: bool,
    pub accept_android_license: bool,
}

pub fn cache_root() -> PathBuf {
    if let Ok(dir) = env::var("RSFORGE_CACHE_DIR") {
        return PathBuf::from(dir);
    }
    let home = env::var("HOME")
        .or_else(|_| env::var("USERPROFILE"))
        .unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join(".cache").join("rsforge")
}

pub fn prepare_toolchain(target: &TargetSpec, opts: &ToolchainOptions) -> Result<ToolchainEnv, String> {
    match (target.os, target.env) {
        (TargetOs::MacOs, _) => apple::prepare_macos(target, opts),
        (TargetOs::Ios, _) => apple::prepare_ios(target, opts),
        (TargetOs::Android, _) => android::prepare_android(target, opts),
        (TargetOs::Windows, TargetEnv::Msvc) => windows::prepare_windows_msvc(target, opts),
        (TargetOs::Windows, _) => windows::prepare_windows_gnu(target),
        (TargetOs::Linux, _) => linux::prepare_linux(target, opts),
        (TargetOs::Other, _) => Ok(ToolchainEnv {
            vars: BTreeMap::new(),
            summary: format!("host default toolchain for {target}"),
        }),
    }
}

pub(super) fn find_in_path_or_tools(name: &str) -> Option<PathBuf> {
    let exe = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    let cached = cache_root().join("tools").join("bin").join(&exe);
    if cached.is_file() {
        return Some(cached);
    }
    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            let candidate = dir.join(&exe);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

pub(super) fn find_llvm_tool(name: &str, opts: &ToolchainOptions) -> Result<PathBuf, String> {
    let exe = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };

    let mut search_dirs: Vec<PathBuf> = vec![
        cache_root().join("toolchains/llvm/bin"),
        PathBuf::from("/opt/homebrew/opt/llvm/bin"),
        PathBuf::from("/usr/local/opt/llvm/bin"),
    ];
    if let Ok(ndk) = android::find_android_ndk(opts)
        && let Ok(ndk_bin) = android::find_ndk_prebuilt_bin(&ndk)
    {
        search_dirs.push(ndk_bin);
    }
    if let Some(path_var) = env::var_os("PATH") {
        search_dirs.extend(env::split_paths(&path_var));
    }

    for dir in search_dirs {
        let candidate = dir.join(&exe);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    Err(format!(
        "LLVM tool `{name}` not found in PATH, Homebrew LLVM, or Android NDK"
    ))
}

pub(super) fn download_and_extract(
    url: &str,
    archive_path: &Path,
    dest_dir: &Path,
    ext: &str,
) -> Result<(), String> {
    eprintln!("[rsforge] downloading {url}");
    let status = Command::new("curl")
        .args(["-fL", "--retry", "3", "-o"])
        .arg(archive_path)
        .arg(url)
        .status()
        .map_err(|e| format!("failed to run curl: {e}"))?;
    if !status.success() {
        return Err(format!("failed to download toolchain from {url}"));
    }

    eprintln!("[rsforge] extracting into {}", dest_dir.display());
    let tar_flag = match ext {
        "tar.xz" => "-xJf",
        "tar.gz" => "-xzf",
        _ => "-xf",
    };
    let status = Command::new("tar")
        .arg(tar_flag)
        .arg(archive_path)
        .arg("-C")
        .arg(dest_dir)
        .status()
        .map_err(|e| format!("failed to run tar: {e}"))?;
    let _ = fs::remove_file(archive_path);
    if !status.success() {
        return Err(format!("failed to extract {}", archive_path.display()));
    }
    Ok(())
}

pub(super) fn run_stdout(cmd: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new(cmd)
        .args(args)
        .output()
        .map_err(|e| format!("failed to run `{cmd}`: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "`{cmd} {}` failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}
