//! Target toolchain discovery, lazy bootstrapping, and environment injection.
//!
//! 100% Zig-free: resolves native LLVM / GCC / SDK toolchains for each target OS:
//! - **macOS / iOS**: `xcrun` on macOS hosts, or explicit `--apple-sdk` / `RSFORGE_APPLE_SDK`.
//! - **Android**: auto-discovered or `--android-ndk` LLVM toolchain.
//! - **Windows MSVC**: `clang-cl` + `lld-link` + `llvm-lib` paired with an `xwin`-layout
//!   CRT/Windows SDK (`--msvc-sdk` or auto-fetched with `--accept-ms-license`).
//! - **Windows GNU**: lazily cached `llvm-mingw` (`clang` + `lld` + UCRT mingw-w64).
//! - **Linux GNU**: explicit `--sysroot` with LLVM `clang`, or lazily cached Linux GNU
//!   cross-toolchain on macOS hosts.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::proxy::{
    ENV_MSVC_ARCH, ENV_MSVC_CLANG_CL, ENV_MSVC_LLD_LINK, ENV_MSVC_LLVM_LIB, ENV_MSVC_SDK_DIR,
    ENV_PROXY_CLANG, ENV_PROXY_CLANGXX, ENV_PROXY_SYSROOT, ENV_PROXY_TARGET,
    ensure_llvm_proxy_links, ensure_msvc_proxy_links,
};
use crate::target::{TargetEnv, TargetOs, TargetSpec};

const LLVM_MINGW_TAG: &str = "20261117";
const LINUX_CROSS_TAG: &str = "v15.2.0";
const ANDROID_API_LEVEL: u32 = 24;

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
        (TargetOs::MacOs, _) => prepare_macos(target, opts),
        (TargetOs::Ios, _) => prepare_ios(target, opts),
        (TargetOs::Android, _) => prepare_android(target, opts),
        (TargetOs::Windows, TargetEnv::Msvc) => prepare_windows_msvc(target, opts),
        (TargetOs::Windows, _) => prepare_windows_gnu(target),
        (TargetOs::Linux, _) => prepare_linux(target, opts),
        (TargetOs::Other, _) => Ok(ToolchainEnv {
            vars: BTreeMap::new(),
            summary: format!("host default toolchain for {target}"),
        }),
    }
}

fn resolve_apple_sdk(sdk_name: &str, opts: &ToolchainOptions) -> Result<String, String> {
    if let Some(path) = &opts.apple_sdk {
        if !path.is_dir() {
            return Err(format!("specified --apple-sdk does not exist: {}", path.display()));
        }
        return Ok(path.display().to_string());
    }
    if let Ok(val) = env::var("RSFORGE_APPLE_SDK") {
        let p = PathBuf::from(&val);
        if p.is_dir() {
            return Ok(val);
        }
    }
    if cfg!(target_os = "macos") {
        return run_stdout("xcrun", &["--sdk", sdk_name, "--show-sdk-path"]);
    }
    Err(format!(
        "building for `{sdk_name}` on non-macOS host requires --apple-sdk <PATH> or RSFORGE_APPLE_SDK"
    ))
}

fn prepare_macos(target: &TargetSpec, opts: &ToolchainOptions) -> Result<ToolchainEnv, String> {
    let sdk = resolve_apple_sdk("macosx", opts)?;
    let mut vars = BTreeMap::new();
    vars.insert("SDKROOT".to_string(), sdk.clone());
    Ok(ToolchainEnv {
        vars,
        summary: format!("Apple macOS SDK ({sdk}) for {target}"),
    })
}

fn prepare_ios(target: &TargetSpec, opts: &ToolchainOptions) -> Result<ToolchainEnv, String> {
    let sdk_name = if target.is_ios_simulator() {
        "iphonesimulator"
    } else {
        "iphoneos"
    };
    let sdk = resolve_apple_sdk(sdk_name, opts)?;
    let mut vars = BTreeMap::new();
    vars.insert("SDKROOT".to_string(), sdk.clone());
    vars.insert("IPHONEOS_DEPLOYMENT_TARGET".to_string(), "13.0".to_string());
    Ok(ToolchainEnv {
        vars,
        summary: format!("Apple {sdk_name} SDK ({sdk}) for {target}"),
    })
}

fn prepare_android(target: &TargetSpec, opts: &ToolchainOptions) -> Result<ToolchainEnv, String> {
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

fn prepare_windows_msvc(
    target: &TargetSpec,
    opts: &ToolchainOptions,
) -> Result<ToolchainEnv, String> {
    // On Windows hosts, reuse an existing Visual Studio / MSVC installation unless
    // the user explicitly pinned `--msvc-sdk`.
    if cfg!(target_os = "windows")
        && opts.msvc_sdk.is_none()
        && env::var_os("RSFORGE_MSVC_SDK").is_none()
        && has_host_visual_studio()
    {
        return Ok(ToolchainEnv {
            vars: BTreeMap::new(),
            summary: format!("host Visual Studio MSVC toolchain for {target}"),
        });
    }

    let sdk = resolve_msvc_sdk(opts)?;
    let arch = target.msvc_arch_dir()?;
    let clang_cl = find_llvm_tool("clang-cl", opts)?;
    let lld_link = find_llvm_tool("lld-link", opts)?;
    let llvm_lib = find_llvm_tool("llvm-lib", opts)?;

    let proxy_dir = cache_root().join("proxy-bin");
    let (proxy_cc, proxy_ld, proxy_lib) = ensure_msvc_proxy_links(&proxy_dir)?;

    let lower = target.env_lower();
    let upper = target.env_upper();
    let mut vars = BTreeMap::new();
    vars.insert(ENV_MSVC_CLANG_CL.to_string(), clang_cl.display().to_string());
    vars.insert(ENV_MSVC_LLD_LINK.to_string(), lld_link.display().to_string());
    vars.insert(ENV_MSVC_LLVM_LIB.to_string(), llvm_lib.display().to_string());
    vars.insert(ENV_MSVC_SDK_DIR.to_string(), sdk.display().to_string());
    vars.insert(ENV_MSVC_ARCH.to_string(), arch.to_string());
    vars.insert(ENV_PROXY_TARGET.to_string(), target.cargo_triple.clone());

    vars.insert(format!("CC_{lower}"), proxy_cc.display().to_string());
    vars.insert(format!("CXX_{lower}"), proxy_cc.display().to_string());
    vars.insert(format!("AR_{lower}"), proxy_lib.display().to_string());
    vars.insert(
        format!("CARGO_TARGET_{upper}_LINKER"),
        proxy_ld.display().to_string(),
    );

    Ok(ToolchainEnv {
        vars,
        summary: format!(
            "clang-cl + lld-link + MSVC SDK ({}) for {target}",
            sdk.display()
        ),
    })
}

fn prepare_windows_gnu(target: &TargetSpec) -> Result<ToolchainEnv, String> {
    let mingw_root = ensure_llvm_mingw_toolchain()?;
    let bin = mingw_root.join("bin");
    let prefix = target.mingw_prefix()?;
    let exe = if cfg!(windows) { ".exe" } else { "" };

    let cc = bin.join(format!("{prefix}-clang{exe}"));
    let cxx = bin.join(format!("{prefix}-clang++{exe}"));
    let ar = bin.join(format!("llvm-ar{exe}"));
    let ranlib = bin.join(format!("llvm-ranlib{exe}"));

    for tool in [&cc, &cxx, &ar] {
        if !tool.is_file() {
            return Err(format!("missing llvm-mingw tool: {}", tool.display()));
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

    Ok(ToolchainEnv {
        vars,
        summary: format!("llvm-mingw ({LLVM_MINGW_TAG}, {prefix}-clang + lld) for {target}"),
    })
}

fn prepare_linux(target: &TargetSpec, opts: &ToolchainOptions) -> Result<ToolchainEnv, String> {
    if let Some(sysroot) = opts
        .sysroot
        .clone()
        .or_else(|| env::var_os("RSFORGE_SYSROOT").map(PathBuf::from))
    {
        return prepare_linux_with_sysroot(target, &sysroot, opts);
    }

    if cfg!(target_os = "linux") {
        return Ok(ToolchainEnv {
            vars: BTreeMap::new(),
            summary: format!("host Linux toolchain for {target}"),
        });
    }

    let tc_root = ensure_linux_cross_toolchain(&target.cargo_triple)?;
    let bin = tc_root.join("bin");
    let cc = bin.join(format!("{}-gcc", target.cargo_triple));
    let cxx = bin.join(format!("{}-g++", target.cargo_triple));
    let ar = bin.join(format!("{}-ar", target.cargo_triple));
    let ranlib = bin.join(format!("{}-ranlib", target.cargo_triple));

    for tool in [&cc, &cxx, &ar] {
        if !tool.is_file() {
            return Err(format!("missing Linux cross-toolchain tool: {}", tool.display()));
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

    Ok(ToolchainEnv {
        vars,
        summary: format!(
            "Linux GNU cross-toolchain ({LINUX_CROSS_TAG}, {}) for {target}",
            target.cargo_triple
        ),
    })
}

fn prepare_linux_with_sysroot(
    target: &TargetSpec,
    sysroot: &Path,
    opts: &ToolchainOptions,
) -> Result<ToolchainEnv, String> {
    let clang = find_llvm_tool("clang", opts)?;
    let clangxx = find_llvm_tool("clang++", opts)?;
    let ar = find_llvm_tool("llvm-ar", opts)?;
    let proxy_dir = cache_root().join("proxy-bin");
    let (proxy_cc, proxy_cxx) = ensure_llvm_proxy_links(&proxy_dir)?;

    let lower = target.env_lower();
    let upper = target.env_upper();
    let mut vars = BTreeMap::new();
    vars.insert(ENV_PROXY_CLANG.to_string(), clang.display().to_string());
    vars.insert(ENV_PROXY_CLANGXX.to_string(), clangxx.display().to_string());
    vars.insert(ENV_PROXY_TARGET.to_string(), target.cargo_triple.clone());
    vars.insert(ENV_PROXY_SYSROOT.to_string(), sysroot.display().to_string());
    vars.insert(format!("CC_{lower}"), proxy_cc.display().to_string());
    vars.insert(format!("CXX_{lower}"), proxy_cxx.display().to_string());
    vars.insert(format!("AR_{lower}"), ar.display().to_string());
    vars.insert(
        format!("CARGO_TARGET_{upper}_LINKER"),
        proxy_cc.display().to_string(),
    );

    Ok(ToolchainEnv {
        vars,
        summary: format!("LLVM clang + custom sysroot ({}) for {target}", sysroot.display()),
    })
}

fn ensure_llvm_mingw_toolchain() -> Result<PathBuf, String> {
    let archive_stem = match (env::consts::ARCH, env::consts::OS) {
        (_, "macos") => format!("llvm-mingw-{LLVM_MINGW_TAG}-ucrt-macos-universal"),
        ("x86_64", "linux") => format!("llvm-mingw-{LLVM_MINGW_TAG}-ucrt-ubuntu-22.04-x86_64"),
        ("aarch64", "linux") => format!("llvm-mingw-{LLVM_MINGW_TAG}-ucrt-ubuntu-22.04-aarch64"),
        ("x86_64", "windows") => format!("llvm-mingw-{LLVM_MINGW_TAG}-ucrt-x86_64"),
        (a, o) => return Err(format!("unsupported host for llvm-mingw auto-bootstrap: {a}-{o}")),
    };

    let toolchains_dir = cache_root().join("toolchains");
    let root_dir = toolchains_dir.join(&archive_stem);
    if root_dir.join("bin").is_dir() {
        return Ok(root_dir);
    }

    fs::create_dir_all(&toolchains_dir)
        .map_err(|e| format!("failed to create {}: {e}", toolchains_dir.display()))?;

    let ext = if cfg!(windows) { "zip" } else { "tar.xz" };
    let archive_name = format!("{archive_stem}.{ext}");
    let archive_path = toolchains_dir.join(&archive_name);
    let url = format!(
        "https://github.com/mstorsjo/llvm-mingw/releases/download/{LLVM_MINGW_TAG}/{archive_name}"
    );

    download_and_extract(&url, &archive_path, &toolchains_dir, ext)?;
    if !root_dir.join("bin").is_dir() {
        return Err(format!(
            "extracted llvm-mingw missing bin/ under {}",
            root_dir.display()
        ));
    }
    Ok(root_dir)
}

fn ensure_linux_cross_toolchain(triple: &str) -> Result<PathBuf, String> {
    let host_suffix = match (env::consts::ARCH, env::consts::OS) {
        ("aarch64", "macos") => "aarch64-darwin",
        ("x86_64", "macos") => "x86_64-darwin",
        (a, o) => {
            return Err(format!(
                "auto Linux GNU cross-toolchain is currently supported on macOS hosts (got {a}-{o}); pass --sysroot <PATH>"
            ));
        }
    };

    let toolchains_dir = cache_root().join("toolchains").join("linux-gnu");
    let root_dir = toolchains_dir.join(format!("{triple}-{LINUX_CROSS_TAG}"));
    if root_dir.join("bin").is_dir() {
        return Ok(root_dir);
    }

    fs::create_dir_all(&root_dir)
        .map_err(|e| format!("failed to create {}: {e}", root_dir.display()))?;

    let archive_name = format!("{triple}-{host_suffix}.tar.gz");
    let archive_path = toolchains_dir.join(&archive_name);
    let url = format!(
        "https://github.com/messense/homebrew-macos-cross-toolchains/releases/download/{LINUX_CROSS_TAG}/{archive_name}"
    );

    download_and_extract(&url, &archive_path, &root_dir, "tar.gz")?;
    if !root_dir.join("bin").is_dir() {
        // Some archives wrap contents in a single top-level directory.
        if let Ok(entries) = fs::read_dir(&root_dir) {
            for entry in entries.flatten() {
                if entry.path().join("bin").is_dir() {
                    return Ok(entry.path());
                }
            }
        }
        return Err(format!(
            "extracted Linux cross-toolchain missing bin/ under {}",
            root_dir.display()
        ));
    }
    Ok(root_dir)
}

fn download_and_extract(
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

fn has_host_visual_studio() -> bool {
    if env::var_os("VCToolsInstallDir").is_some() || env::var_os("VCINSTALLDIR").is_some() {
        return true;
    }
    let vswhere = PathBuf::from(r"C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe");
    if vswhere.is_file()
        && let Ok(out) = Command::new(vswhere)
            .args(["-latest", "-requires", "Microsoft.VisualStudio.Component.VC.Tools.x86.x64", "-property", "installationPath"])
            .output()
    {
        return out.status.success() && !String::from_utf8_lossy(&out.stdout).trim().is_empty();
    }
    false
}

fn resolve_msvc_sdk(opts: &ToolchainOptions) -> Result<PathBuf, String> {
    if let Some(path) = &opts.msvc_sdk {
        if path.join("crt").is_dir() && path.join("sdk").is_dir() {
            return Ok(path.clone());
        }
        return Err(format!(
            "specified --msvc-sdk `{}` must contain `crt/` and `sdk/` directories (xwin splat layout)",
            path.display()
        ));
    }
    if let Ok(val) = env::var("RSFORGE_MSVC_SDK") {
        let p = PathBuf::from(&val);
        if p.join("crt").is_dir() && p.join("sdk").is_dir() {
            return Ok(p);
        }
    }
    let default_dir = cache_root().join("sysroots").join("msvc");
    if default_dir.join("crt").is_dir() && default_dir.join("sdk").is_dir() {
        return Ok(default_dir);
    }

    let accepted = opts.accept_ms_license
        || matches!(
            env::var("RSFORGE_ACCEPT_MS_LICENSE").as_deref(),
            Ok("1") | Ok("true") | Ok("yes")
        );
    if !accepted {
        return Err(format!(
            "MSVC SDK not found at {}. Re-run with `--accept-ms-license` (or set RSFORGE_ACCEPT_MS_LICENSE=1) to automatically fetch CRT + Windows SDK from Microsoft, or pass `--msvc-sdk <PATH>`.",
            default_dir.display()
        ));
    }

    let xwin = ensure_xwin_tool()?;
    let xwin_cache = cache_root().join("xwin-cache");
    eprintln!(
        "[rsforge] fetching MSVC CRT & Windows SDK into {} via xwin...",
        default_dir.display()
    );
    let status = Command::new(&xwin)
        .args(["--accept-license", "--cache-dir"])
        .arg(&xwin_cache)
        .args(["splat", "--output"])
        .arg(&default_dir)
        .status()
        .map_err(|e| format!("failed to run xwin: {e}"))?;
    if !status.success() {
        return Err("xwin splat failed while fetching MSVC SDK".to_string());
    }
    if default_dir.join("crt").is_dir() && default_dir.join("sdk").is_dir() {
        Ok(default_dir)
    } else {
        Err(format!(
            "xwin finished but `{}` is missing `crt/` or `sdk/`",
            default_dir.display()
        ))
    }
}

fn ensure_xwin_tool() -> Result<PathBuf, String> {
    let exe = if cfg!(windows) { "xwin.exe" } else { "xwin" };
    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            let candidate = dir.join(exe);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }

    let tools_root = cache_root().join("tools");
    let cached_bin = tools_root.join("bin").join(exe);
    if cached_bin.is_file() {
        return Ok(cached_bin);
    }

    fs::create_dir_all(&tools_root)
        .map_err(|e| format!("failed to create {}: {e}", tools_root.display()))?;

    let cargo = env::var("HOME")
        .or_else(|_| env::var("USERPROFILE"))
        .map(|h| {
            PathBuf::from(h)
                .join(".cargo/bin")
                .join(if cfg!(windows) { "cargo.exe" } else { "cargo" })
        })
        .ok()
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("cargo"));

    eprintln!(
        "[rsforge] bootstrapping private xwin tool into {}...",
        tools_root.display()
    );
    let status = Command::new(&cargo)
        .args(["install", "--locked", "xwin", "--root"])
        .arg(&tools_root)
        .status()
        .map_err(|e| format!("failed to bootstrap xwin via cargo: {e}"))?;
    if !status.success() || !cached_bin.is_file() {
        return Err("failed to install xwin into rsforge cache".to_string());
    }
    Ok(cached_bin)
}

fn find_llvm_tool(name: &str, opts: &ToolchainOptions) -> Result<PathBuf, String> {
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
    if let Ok(ndk) = find_android_ndk(opts)
        && let Ok(ndk_bin) = find_ndk_prebuilt_bin(&ndk)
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

fn find_android_ndk(opts: &ToolchainOptions) -> Result<PathBuf, String> {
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

fn find_ndk_prebuilt_bin(ndk: &Path) -> Result<PathBuf, String> {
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

fn run_stdout(cmd: &str, args: &[&str]) -> Result<String, String> {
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
