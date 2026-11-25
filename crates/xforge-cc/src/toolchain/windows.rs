//! Windows MSVC (host VS / vcvars / `xwin` + `clang-cl` + `lld-link`) and
//! Windows GNU (`llvm-mingw`) toolchain setup.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use super::{
    ToolchainEnv, ToolchainOptions, cache_root, download_and_extract, find_in_path_or_tools,
    find_llvm_tool,
};
use crate::proxy::{
    ENV_MSVC_ARCH, ENV_MSVC_CLANG_CL, ENV_MSVC_LLD_LINK, ENV_MSVC_LLVM_LIB, ENV_MSVC_SDK_DIR,
    ENV_PROXY_TARGET, ensure_msvc_proxy_links,
};
use crate::target::TargetSpec;

const LLVM_MINGW_TAG: &str = "20261117";

pub(super) fn prepare_windows_msvc(
    target: &TargetSpec,
    opts: &ToolchainOptions,
) -> Result<ToolchainEnv, String> {
    // Reuse an existing Visual Studio / MSVC environment on Windows hosts, or a
    // pre-configured vcvars/msvc-wine environment (`VCINSTALLDIR` + `VSINSTALLDIR`),
    // unless the user explicitly pinned `--msvc-sdk`.
    if opts.msvc_sdk.is_none()
        && env::var_os("XFORGE_MSVC_SDK").is_none()
        && (has_vcvars_env() || (cfg!(target_os = "windows") && has_host_visual_studio()))
    {
        return Ok(ToolchainEnv {
            vars: BTreeMap::new(),
            summary: format!("host Visual Studio / vcvars MSVC toolchain for {target}"),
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

pub(super) fn prepare_windows_gnu(target: &TargetSpec) -> Result<ToolchainEnv, String> {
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

fn has_vcvars_env() -> bool {
    env::var_os("VCToolsInstallDir").is_some()
        || (env::var_os("VCINSTALLDIR").is_some() && env::var_os("VSINSTALLDIR").is_some())
}

fn has_host_visual_studio() -> bool {
    let vswhere = PathBuf::from(r"C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe");
    if vswhere.is_file()
        && let Ok(out) = Command::new(vswhere)
            .args([
                "-latest",
                "-products",
                "*",
                "-requires",
                "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
                "-property",
                "installationPath",
            ])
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
    if let Ok(val) = env::var("XFORGE_MSVC_SDK") {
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
            env::var("XFORGE_ACCEPT_MS_LICENSE").as_deref(),
            Ok("1") | Ok("true") | Ok("yes")
        );
    if !accepted {
        return Err(format!(
            "MSVC SDK not found at {}. Re-run with `--accept-ms-license` (or set XFORGE_ACCEPT_MS_LICENSE=1) to automatically fetch CRT + Windows SDK from Microsoft, or pass `--msvc-sdk <PATH>`.",
            default_dir.display()
        ));
    }

    let xwin = ensure_xwin_tool()?;
    let xwin_cache = cache_root()
        .parent()
        .map(|p| p.join("xwin"))
        .unwrap_or_else(|| cache_root().join("xwin"));
    eprintln!(
        "[xforge] fetching MSVC CRT & Windows SDK into {} via xwin...",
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
    if let Some(found) = find_in_path_or_tools("xwin") {
        return Ok(found);
    }

    let exe = if cfg!(windows) { "xwin.exe" } else { "xwin" };
    let tools_root = cache_root().join("tools");
    let cached_bin = tools_root.join("bin").join(exe);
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
        "[xforge] bootstrapping private xwin tool into {}...",
        tools_root.display()
    );
    let status = Command::new(&cargo)
        .args(["install", "--locked", "xwin", "--root"])
        .arg(&tools_root)
        .status()
        .map_err(|e| format!("failed to bootstrap xwin via cargo: {e}"))?;
    if !status.success() || !cached_bin.is_file() {
        return Err("failed to install xwin into xforge cache".to_string());
    }
    Ok(cached_bin)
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
