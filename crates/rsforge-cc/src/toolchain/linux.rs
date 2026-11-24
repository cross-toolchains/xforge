//! Linux GNU cross-toolchain and custom `--sysroot` LLVM setup.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use super::{ToolchainEnv, ToolchainOptions, cache_root, download_and_extract, find_llvm_tool};
use crate::proxy::{
    ENV_PROXY_CLANG, ENV_PROXY_CLANGXX, ENV_PROXY_SYSROOT, ENV_PROXY_TARGET,
    ensure_llvm_proxy_links,
};
use crate::target::TargetSpec;

const LINUX_CROSS_TAG: &str = "v15.2.0";

pub(super) fn prepare_linux(target: &TargetSpec, opts: &ToolchainOptions) -> Result<ToolchainEnv, String> {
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
