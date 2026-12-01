//! Cross-host multicall toolchain proxy.
//!
//! Instead of generating platform-specific shell scripts (`.sh` / `.cmd`), `xforge`
//! materializes links to its own executable (`xforge-clang-cl`, `xforge-lld-link`,
//! `xforge-clang`, etc.). When `cargo` or `cc-rs` invokes a proxy binary, `xforge`
//! strips conflicting `--target` arguments, injects SDK include/library paths, and
//! forwards directly to the underlying LLVM compiler or linker.

use std::env;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

pub const ENV_PROXY_TARGET: &str = "XFORGE_PROXY_TARGET";
pub const ENV_PROXY_CLANG: &str = "XFORGE_PROXY_CLANG";
pub const ENV_PROXY_CLANGXX: &str = "XFORGE_PROXY_CLANGXX";
pub const ENV_PROXY_SYSROOT: &str = "XFORGE_PROXY_SYSROOT";
pub const ENV_MSVC_CLANG_CL: &str = "XFORGE_PROXY_CLANG_CL";
pub const ENV_MSVC_LLD_LINK: &str = "XFORGE_PROXY_LLD_LINK";
pub const ENV_MSVC_LLVM_LIB: &str = "XFORGE_PROXY_LLVM_LIB";
pub const ENV_MSVC_SDK_DIR: &str = "XFORGE_PROXY_MSVC_SDK";
pub const ENV_MSVC_ARCH: &str = "XFORGE_PROXY_MSVC_ARCH";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyRole {
    Clang,
    ClangXx,
    ClangCl,
    LldLink,
    LlvmLib,
}

impl ProxyRole {
    pub fn binary_name(self) -> &'static str {
        if cfg!(windows) {
            match self {
                Self::Clang => "xforge-clang.exe",
                Self::ClangXx => "xforge-clang++.exe",
                Self::ClangCl => "xforge-clang-cl.exe",
                Self::LldLink => "xforge-lld-link.exe",
                Self::LlvmLib => "xforge-llvm-lib.exe",
            }
        } else {
            match self {
                Self::Clang => "xforge-clang",
                Self::ClangXx => "xforge-clang++",
                Self::ClangCl => "xforge-clang-cl",
                Self::LldLink => "xforge-lld-link",
                Self::LlvmLib => "xforge-llvm-lib",
            }
        }
    }
}

/// Checks `argv[0]` to see if `xforge` was invoked as a multicall toolchain proxy.
pub fn detect_role() -> Option<ProxyRole> {
    let arg0 = env::args_os().next()?;
    let stem = Path::new(&arg0).file_stem()?.to_str()?;
    match stem {
        "xforge-clang" => Some(ProxyRole::Clang),
        "xforge-clang++" => Some(ProxyRole::ClangXx),
        "xforge-clang-cl" => Some(ProxyRole::ClangCl),
        "xforge-lld-link" => Some(ProxyRole::LldLink),
        "xforge-llvm-lib" => Some(ProxyRole::LlvmLib),
        _ => None,
    }
}

/// Executes the multicall proxy by forwarding to the configured LLVM backend.
pub fn run_proxy(role: ProxyRole) -> ExitCode {
    match role {
        ProxyRole::Clang => run_llvm_clang(false),
        ProxyRole::ClangXx => run_llvm_clang(true),
        ProxyRole::ClangCl => run_msvc_clang_cl(),
        ProxyRole::LldLink => run_msvc_lld_link(),
        ProxyRole::LlvmLib => run_msvc_llvm_lib(),
    }
}

fn run_llvm_clang(cpp: bool) -> ExitCode {
    let env_key = if cpp {
        ENV_PROXY_CLANGXX
    } else {
        ENV_PROXY_CLANG
    };
    let clang = match env::var_os(env_key) {
        Some(v) => PathBuf::from(v),
        None => {
            eprintln!("[xforge-proxy] missing {env_key}");
            return ExitCode::FAILURE;
        }
    };
    let target = match env::var(ENV_PROXY_TARGET) {
        Ok(v) => v,
        Err(_) => {
            eprintln!("[xforge-proxy] missing {ENV_PROXY_TARGET}");
            return ExitCode::FAILURE;
        }
    };

    let mut cmd = Command::new(&clang);
    cmd.arg(format!("--target={target}"));
    if let Some(sysroot) = env::var_os(ENV_PROXY_SYSROOT) {
        cmd.arg("--sysroot").arg(sysroot);
    }
    cmd.args(filter_target_args(env::args_os().skip(1)));
    exec_status(&mut cmd, &clang)
}

fn run_msvc_clang_cl() -> ExitCode {
    let clang_cl = match env::var_os(ENV_MSVC_CLANG_CL) {
        Some(v) => PathBuf::from(v),
        None => {
            eprintln!("[xforge-proxy] missing {ENV_MSVC_CLANG_CL}");
            return ExitCode::FAILURE;
        }
    };
    let target = match env::var(ENV_PROXY_TARGET) {
        Ok(v) => v,
        Err(_) => {
            eprintln!("[xforge-proxy] missing {ENV_PROXY_TARGET}");
            return ExitCode::FAILURE;
        }
    };
    let sdk = match env::var_os(ENV_MSVC_SDK_DIR) {
        Some(v) => PathBuf::from(v),
        None => {
            eprintln!("[xforge-proxy] missing {ENV_MSVC_SDK_DIR}");
            return ExitCode::FAILURE;
        }
    };

    let mut cmd = Command::new(&clang_cl);
    cmd.arg(format!("--target={target}"))
        .arg("/imsvc")
        .arg(sdk.join("crt/include"))
        .arg("/imsvc")
        .arg(sdk.join("sdk/include/ucrt"))
        .arg("/imsvc")
        .arg(sdk.join("sdk/include/um"))
        .arg("/imsvc")
        .arg(sdk.join("sdk/include/shared"));

    let vfs = sdk.join("winsdk_vfs_overlay.yaml");
    if vfs.is_file() {
        cmd.arg("-Xclang")
            .arg("-ivfsoverlay")
            .arg("-Xclang")
            .arg(vfs);
    }

    cmd.args(filter_target_args(env::args_os().skip(1)));
    exec_status(&mut cmd, &clang_cl)
}

fn run_msvc_lld_link() -> ExitCode {
    let lld_link = match env::var_os(ENV_MSVC_LLD_LINK) {
        Some(v) => PathBuf::from(v),
        None => {
            eprintln!("[xforge-proxy] missing {ENV_MSVC_LLD_LINK}");
            return ExitCode::FAILURE;
        }
    };
    let sdk = match env::var_os(ENV_MSVC_SDK_DIR) {
        Some(v) => PathBuf::from(v),
        None => {
            eprintln!("[xforge-proxy] missing {ENV_MSVC_SDK_DIR}");
            return ExitCode::FAILURE;
        }
    };
    let arch = env::var(ENV_MSVC_ARCH).unwrap_or_else(|_| "x86_64".to_string());

    let mut cmd = Command::new(&lld_link);
    cmd.arg(format!(
        "/libpath:{}",
        sdk.join("crt/lib").join(&arch).display()
    ))
    .arg(format!(
        "/libpath:{}",
        sdk.join("sdk/lib/ucrt").join(&arch).display()
    ))
    .arg(format!(
        "/libpath:{}",
        sdk.join("sdk/lib/um").join(&arch).display()
    ));
    cmd.args(env::args_os().skip(1));
    exec_status(&mut cmd, &lld_link)
}

fn run_msvc_llvm_lib() -> ExitCode {
    let llvm_lib = match env::var_os(ENV_MSVC_LLVM_LIB) {
        Some(v) => PathBuf::from(v),
        None => {
            eprintln!("[xforge-proxy] missing {ENV_MSVC_LLVM_LIB}");
            return ExitCode::FAILURE;
        }
    };
    let mut cmd = Command::new(&llvm_lib);
    cmd.args(env::args_os().skip(1));
    exec_status(&mut cmd, &llvm_lib)
}

fn exec_status(cmd: &mut Command, bin: &Path) -> ExitCode {
    match cmd.status() {
        Ok(status) => match status.code() {
            Some(code) => ExitCode::from(code as u8),
            None => ExitCode::FAILURE,
        },
        Err(err) => {
            eprintln!("[xforge-proxy] failed to exec `{}`: {err}", bin.display());
            ExitCode::FAILURE
        }
    }
}

/// Materializes multicall proxy links for sysroot-backed LLVM `clang` / `clang++`.
pub fn ensure_llvm_proxy_links(dir: &Path) -> Result<(PathBuf, PathBuf), String> {
    let self_exe = env::current_exe()
        .map_err(|e| format!("failed to resolve current xforge executable: {e}"))?;
    fs::create_dir_all(dir)
        .map_err(|e| format!("failed to create proxy dir {}: {e}", dir.display()))?;

    let cc = link_or_copy(&self_exe, &dir.join(ProxyRole::Clang.binary_name()))?;
    let cxx = link_or_copy(&self_exe, &dir.join(ProxyRole::ClangXx.binary_name()))?;
    Ok((cc, cxx))
}

/// Materializes multicall proxy links for Windows MSVC targets (`clang-cl`, `lld-link`, `llvm-lib`).
pub fn ensure_msvc_proxy_links(dir: &Path) -> Result<(PathBuf, PathBuf, PathBuf), String> {
    let self_exe = env::current_exe()
        .map_err(|e| format!("failed to resolve current xforge executable: {e}"))?;
    fs::create_dir_all(dir)
        .map_err(|e| format!("failed to create proxy dir {}: {e}", dir.display()))?;

    let clang_cl = link_or_copy(&self_exe, &dir.join(ProxyRole::ClangCl.binary_name()))?;
    let lld_link = link_or_copy(&self_exe, &dir.join(ProxyRole::LldLink.binary_name()))?;
    let llvm_lib = link_or_copy(&self_exe, &dir.join(ProxyRole::LlvmLib.binary_name()))?;
    Ok((clang_cl, lld_link, llvm_lib))
}

fn link_or_copy(src: &Path, dst: &Path) -> Result<PathBuf, String> {
    if dst.exists() || dst.symlink_metadata().is_ok() {
        let _ = fs::remove_file(dst);
    }
    #[cfg(unix)]
    {
        if std::os::unix::fs::symlink(src, dst).is_ok() {
            return Ok(dst.to_path_buf());
        }
    }
    if fs::hard_link(src, dst).is_ok() {
        return Ok(dst.to_path_buf());
    }
    fs::copy(src, dst).map_err(|e| {
        format!(
            "failed to materialize proxy {} -> {}: {e}",
            src.display(),
            dst.display()
        )
    })?;
    Ok(dst.to_path_buf())
}

pub fn filter_target_args<I>(args: I) -> Vec<OsString>
where
    I: IntoIterator<Item = OsString>,
{
    let mut out = Vec::new();
    let mut skip_next = false;
    for arg in args {
        if skip_next {
            skip_next = false;
            continue;
        }
        if let Some(s) = arg.to_str() {
            if s.starts_with("--target=") {
                continue;
            }
            if s == "-target" {
                skip_next = true;
                continue;
            }
        }
        out.push(arg);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_conflicting_target_flags() {
        let input: Vec<OsString> = vec![
            "-O2".into(),
            "--target=x86_64-unknown-linux-gnu".into(),
            "-target".into(),
            "aarch64-apple-darwin".into(),
            "-I".into(),
            "include".into(),
        ];
        let got = filter_target_args(input);
        let expected: Vec<OsString> = vec!["-O2".into(), "-I".into(), "include".into()];
        assert_eq!(got, expected);
    }
}
