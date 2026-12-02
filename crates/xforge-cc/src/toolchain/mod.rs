//! Target toolchain orchestration powered by [`xcompiler`] (`xllvm` + `xgcc`)
//! and [`xsysroot`] (`xlinux`, `xmac`, `xios`, `xdroid`, `xohos`, `xwindows`).

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use xcompiler::{CompilerBackend, ResolveOptions, ResolvedCompiler, resolve_compiler};
use xsysroot::{xdroid, xios, xlinux, xmac, xohos, xwindows};
use xtarget::Endianness;

use crate::target::{TargetEnv, TargetOs, TargetSpec};

#[derive(Debug, Default, Clone)]
pub struct ToolchainEnv {
    /// Target-scoped environment variables (`CC_<triple>`, `CXX_<triple>`, `AR_<triple>`,
    /// `CARGO_TARGET_<TRIPLE>_LINKER`, etc.) safe for `cargo build`.
    /// Global variables like `CC`/`SDKROOT` are intentionally excluded here so host
    /// `build.rs` scripts and proc-macros are not polluted (use `generic_vars()` when needed).
    pub vars: BTreeMap<String, String>,
    pub summary: String,
    pub cc: Option<PathBuf>,
    pub cxx: Option<PathBuf>,
    pub ar: Option<PathBuf>,
    pub ranlib: Option<PathBuf>,
    pub linker: Option<PathBuf>,
    pub sdkroot: Option<PathBuf>,
}

impl ToolchainEnv {
    /// Returns a full environment map suitable for generic commands (`xforge run`,
    /// `xforge env`, `xforge go`, Make/Autotools, Python/Node native builds) by
    /// adding bare `CC`/`CXX`/`AR`/`RANLIB`/`CFLAGS`/`CXXFLAGS` and Go CGO vars.
    pub fn generic_vars(&self, target: &TargetSpec) -> BTreeMap<String, String> {
        let mut out = self.vars.clone();
        if let Some(cc) = &self.cc {
            out.insert("CC".to_string(), cc.display().to_string());
        }
        if let Some(cxx) = &self.cxx {
            out.insert("CXX".to_string(), cxx.display().to_string());
        }
        if let Some(ar) = &self.ar {
            out.insert("AR".to_string(), ar.display().to_string());
        }
        if let Some(ranlib) = &self.ranlib {
            out.insert("RANLIB".to_string(), ranlib.display().to_string());
        }
        if let Some(sdkroot) = &self.sdkroot {
            out.insert("SDKROOT".to_string(), sdkroot.display().to_string());
        }
        let lower = target.env_lower();
        if let Some(cflags) = self.vars.get(&format!("CFLAGS_{lower}")) {
            out.insert("CFLAGS".to_string(), cflags.clone());
        }
        if let Some(cxxflags) = self.vars.get(&format!("CXXFLAGS_{lower}")) {
            out.insert("CXXFLAGS".to_string(), cxxflags.clone());
        }
        if let Some(inner) = &target.inner {
            if let Some(goos) = inner.golang_os() {
                out.insert("GOOS".to_string(), goos.to_string());
            }
            if let Some(goarch) = inner.golang_arch() {
                out.insert("GOARCH".to_string(), goarch.to_string());
            }
            if inner.golang_os().is_some() && inner.golang_arch().is_some() {
                out.insert("CGO_ENABLED".to_string(), "1".to_string());
            }
        }
        out
    }
}

#[derive(Debug, Clone)]
pub struct ToolchainOptions {
    /// Preferred compiler backend (`Llvm` by default).
    pub backend: CompilerBackend,
    /// When `false` (default), unsupported `(host, target)` combinations fail strictly.
    /// When `true`, falls back to the alternate backend in `xcompiler`.
    pub fallback: bool,
    /// Optional LLVM version override (defaults to `xcompiler::xllvm::DEFAULT_LLVM_VERSION`).
    pub llvm_version: Option<String>,
    /// Custom macOS/iOS SDK or Xcode `.xip`/`.app` path.
    pub apple_sdk: Option<PathBuf>,
    /// Custom Windows MSVC sysroot override.
    pub msvc_sdk: Option<PathBuf>,
    /// Custom Android NDK path override.
    pub android_ndk: Option<PathBuf>,
    /// Custom OpenHarmony SDK archive path (`--from`).
    pub ohos_sdk: Option<PathBuf>,
    /// Generic sysroot override.
    pub sysroot: Option<PathBuf>,
    pub accept_ms_license: bool,
    pub accept_apple_license: bool,
    pub accept_android_license: bool,
}

impl Default for ToolchainOptions {
    fn default() -> Self {
        Self {
            backend: CompilerBackend::Llvm,
            fallback: false,
            llvm_version: None,
            apple_sdk: None,
            msvc_sdk: None,
            android_ndk: None,
            ohos_sdk: None,
            sysroot: None,
            accept_ms_license: false,
            accept_apple_license: false,
            accept_android_license: false,
        }
    }
}

pub fn cache_root() -> PathBuf {
    if let Ok(dir) = env::var("XFORGE_CACHE_DIR") {
        return PathBuf::from(dir);
    }
    let home = env::var("HOME")
        .or_else(|_| env::var("USERPROFILE"))
        .unwrap_or_else(|_| ".".to_string());
    PathBuf::from(home).join(".cache").join("xforge")
}

fn exe_name(base: &str) -> String {
    if cfg!(windows) {
        format!("{base}.cmd")
    } else {
        base.to_string()
    }
}

fn find_wrapper(bin_dir: &Path, name: &str) -> Option<PathBuf> {
    let primary = bin_dir.join(exe_name(name));
    if primary.is_file() {
        return Some(primary);
    }
    let plain = bin_dir.join(name);
    if plain.is_file() {
        return Some(plain);
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn build_env(
    target: &TargetSpec,
    cc: PathBuf,
    cxx: PathBuf,
    ar: Option<PathBuf>,
    ranlib: Option<PathBuf>,
    linker: PathBuf,
    sdkroot: Option<PathBuf>,
    summary: String,
) -> ToolchainEnv {
    let mut vars = BTreeMap::new();
    let lower = target.env_lower();
    let upper = target.env_upper();
    vars.insert(format!("CC_{lower}"), cc.display().to_string());
    vars.insert(format!("CXX_{lower}"), cxx.display().to_string());
    if let Some(ar_path) = &ar {
        vars.insert(format!("AR_{lower}"), ar_path.display().to_string());
    }
    if let Some(ranlib_path) = &ranlib {
        vars.insert(format!("RANLIB_{lower}"), ranlib_path.display().to_string());
    }
    vars.insert(
        format!("CARGO_TARGET_{upper}_LINKER"),
        linker.display().to_string(),
    );
    ToolchainEnv {
        vars,
        summary,
        cc: Some(cc),
        cxx: Some(cxx),
        ar,
        ranlib,
        linker: Some(linker),
        sdkroot,
    }
}

fn is_native_default_build(target: &TargetSpec, opts: &ToolchainOptions) -> bool {
    if opts.backend != CompilerBackend::Llvm
        || opts.llvm_version.is_some()
        || opts.sysroot.is_some()
        || opts.apple_sdk.is_some()
        || opts.msvc_sdk.is_some()
        || opts.android_ndk.is_some()
        || opts.ohos_sdk.is_some()
        || target.glibc_version.is_some()
    {
        return false;
    }
    xcompiler::xcompiler_core::host_triple()
        .map(|h| h == target.cargo_triple)
        .unwrap_or(false)
}

/// Resolves the host compiler (`xcompiler`) and target sysroot (`xsysroot`),
/// returning the environment variables needed for Cargo, `cc-rs`, CMake, Go, and generic builds.
pub fn prepare_toolchain(
    target: &TargetSpec,
    opts: &ToolchainOptions,
) -> Result<ToolchainEnv, String> {
    if is_native_default_build(target, opts) {
        return Ok(ToolchainEnv {
            summary: format!("native host toolchain ({target})"),
            ..ToolchainEnv::default()
        });
    }

    let mut resolve_opts = ResolveOptions {
        backend: opts.backend,
        fallback: opts.fallback,
        ..ResolveOptions::default()
    };
    if let Some(ver) = &opts.llvm_version {
        resolve_opts.llvm_version = ver.clone();
    }

    let compiler = resolve_compiler(&target.cargo_triple, &resolve_opts)?;
    match compiler {
        ResolvedCompiler::Gcc(gcc) => prepare_gcc_env(target, opts, &gcc),
        ResolvedCompiler::Llvm(llvm) => prepare_llvm_env(target, opts, &llvm),
    }
}

fn prepare_gcc_env(
    target: &TargetSpec,
    opts: &ToolchainOptions,
    gcc: &xcompiler::xgcc::GccToolchain,
) -> Result<ToolchainEnv, String> {
    let mut tc = build_env(
        target,
        gcc.gcc.clone(),
        gcc.gxx.clone(),
        Some(gcc.ar.clone()),
        gcc.ranlib.clone(),
        gcc.gcc.clone(),
        None,
        format!("xgcc {} ({})", gcc.version, gcc.gcc.display()),
    );

    let lower = target.env_lower();
    if let Some(sysroot) = &opts.sysroot {
        let flag = format!("--sysroot={}", sysroot.display());
        tc.vars.insert(format!("CFLAGS_{lower}"), flag.clone());
        tc.vars.insert(format!("CXXFLAGS_{lower}"), flag);
        tc.summary
            .push_str(&format!(" + sysroot {}", sysroot.display()));
    } else if target.os == TargetOs::Linux
        && target.env == TargetEnv::Gnu
        && let Some(glibc) = &target.glibc_version
        && let Ok((linux_target, _)) = xlinux::target::LinuxTarget::parse(&target.cargo_triple)
    {
        let cache_dir = xlinux::splat::default_cache_dir();
        let output_dir = xlinux::splat::default_splat_dir(&cache_dir, &linux_target, glibc);
        let sysroot_dir = output_dir.join("sysroot");
        if !sysroot_dir.is_dir() {
            xlinux::splat::run_splat(&xlinux::splat::SplatOptions {
                target: linux_target,
                glibc: glibc.clone(),
                output_dir,
                cache_dir,
                clang_bin: None,
                verbose: false,
            })?;
        }
        let flag = format!("--sysroot={}", sysroot_dir.display());
        tc.vars.insert(format!("CFLAGS_{lower}"), flag.clone());
        tc.vars.insert(format!("CXXFLAGS_{lower}"), flag);
        tc.summary.push_str(&format!(" + xlinux glibc {glibc}"));
    }

    Ok(tc)
}

fn prepare_llvm_env(
    target: &TargetSpec,
    opts: &ToolchainOptions,
    llvm: &xcompiler::xllvm::LlvmToolchain,
) -> Result<ToolchainEnv, String> {
    match target.os {
        TargetOs::Linux => prepare_linux_llvm(target, opts, llvm),
        TargetOs::MacOs => prepare_macos_llvm(target, opts, llvm),
        TargetOs::Ios => prepare_ios_llvm(target, opts, llvm),
        TargetOs::Android => prepare_android_llvm(target, opts, llvm),
        TargetOs::Ohos => prepare_ohos_llvm(target, opts, llvm),
        TargetOs::Windows => prepare_windows_llvm(target, opts, llvm),
        TargetOs::Wasm | TargetOs::BareMetal | TargetOs::Other => {
            let linker = if target.os == TargetOs::Wasm {
                llvm.lld.clone()
            } else {
                llvm.clang.clone()
            };
            Ok(build_env(
                target,
                llvm.clang.clone(),
                llvm.clangxx.clone(),
                llvm.ar.clone(),
                llvm.ranlib.clone(),
                linker,
                None,
                format!("xllvm {} ({})", llvm.version, llvm.clang.display()),
            ))
        }
    }
}

fn prepare_linux_llvm(
    target: &TargetSpec,
    opts: &ToolchainOptions,
    llvm: &xcompiler::xllvm::LlvmToolchain,
) -> Result<ToolchainEnv, String> {
    if let Some(sysroot) = &opts.sysroot {
        let mut tc = build_env(
            target,
            llvm.clang.clone(),
            llvm.clangxx.clone(),
            llvm.ar.clone(),
            llvm.ranlib.clone(),
            llvm.clang.clone(),
            None,
            format!("xllvm {} + sysroot {}", llvm.version, sysroot.display()),
        );
        let lower = target.env_lower();
        let flag = format!(
            "--target={} --sysroot={}",
            target.cargo_triple,
            sysroot.display()
        );
        tc.vars.insert(format!("CFLAGS_{lower}"), flag.clone());
        tc.vars.insert(format!("CXXFLAGS_{lower}"), flag);
        return Ok(tc);
    }

    let (linux_target, _) = xlinux::target::LinuxTarget::parse(&target.cargo_triple)?;
    let glibc = target
        .glibc_version
        .clone()
        .unwrap_or_else(|| xlinux::target::DEFAULT_GLIBC.to_string());
    let cache_dir = xlinux::splat::default_cache_dir();
    let output_dir = xlinux::splat::default_splat_dir(&cache_dir, &linux_target, &glibc);
    let bin_dir = output_dir.join("bin");
    let cc_name = format!("{}-clang", target.cargo_triple);
    let cxx_name = format!("{}-clang++", target.cargo_triple);

    if find_wrapper(&bin_dir, &cc_name).is_none() {
        xlinux::splat::run_splat(&xlinux::splat::SplatOptions {
            target: linux_target,
            glibc: glibc.clone(),
            output_dir: output_dir.clone(),
            cache_dir,
            clang_bin: Some(llvm.clang.clone()),
            verbose: false,
        })?;
    }

    let cc = find_wrapper(&bin_dir, &cc_name).ok_or_else(|| {
        format!(
            "missing xlinux wrapper `{cc_name}` in {}",
            bin_dir.display()
        )
    })?;
    let cxx = find_wrapper(&bin_dir, &cxx_name).unwrap_or_else(|| cc.clone());
    let abi_note = if target.env == TargetEnv::Musl {
        "musl".to_string()
    } else {
        format!("glibc {glibc}")
    };
    Ok(build_env(
        target,
        cc.clone(),
        cxx,
        llvm.ar.clone(),
        llvm.ranlib.clone(),
        cc,
        None,
        format!("xllvm {} + xlinux ({abi_note})", llvm.version),
    ))
}

fn prepare_macos_llvm(
    target: &TargetSpec,
    opts: &ToolchainOptions,
    llvm: &xcompiler::xllvm::LlvmToolchain,
) -> Result<ToolchainEnv, String> {
    let cache_dir = xmac::splat::default_cache_dir();
    let output_dir = xmac::splat::default_splat_dir(&cache_dir);
    let bin_dir = output_dir.join("bin");
    let sdk_dir = opts
        .apple_sdk
        .clone()
        .unwrap_or_else(|| output_dir.join("MacOSX.sdk"));
    let cc_name = format!("{}-clang", target.cargo_triple);
    let cxx_name = format!("{}-clang++", target.cargo_triple);

    if opts.apple_sdk.is_none() && find_wrapper(&bin_dir, &cc_name).is_none() {
        xmac::splat::run_splat(&xmac::splat::SplatOptions {
            product_id: None,
            output_dir: output_dir.clone(),
            cache_dir,
            clang_bin: Some(llvm.clang.clone()),
            accept_license: opts.accept_apple_license || env::var("XMAC_ACCEPT_LICENSE").is_ok(),
            verbose: false,
        })?;
    }

    let (cc, cxx) = if let Some(cc) = find_wrapper(&bin_dir, &cc_name) {
        let cxx = find_wrapper(&bin_dir, &cxx_name).unwrap_or_else(|| cc.clone());
        (cc, cxx)
    } else {
        (llvm.clang.clone(), llvm.clangxx.clone())
    };
    Ok(build_env(
        target,
        cc.clone(),
        cxx,
        llvm.ar.clone(),
        llvm.ranlib.clone(),
        cc,
        Some(sdk_dir.clone()),
        format!("xllvm {} + xmac ({})", llvm.version, sdk_dir.display()),
    ))
}

fn prepare_ios_llvm(
    target: &TargetSpec,
    opts: &ToolchainOptions,
    llvm: &xcompiler::xllvm::LlvmToolchain,
) -> Result<ToolchainEnv, String> {
    let cache_dir = xios::splat::default_cache_dir();
    let output_dir = xios::splat::default_splat_dir(&cache_dir);
    let bin_dir = output_dir.join("bin");
    let cc_name = format!("{}-clang", target.cargo_triple);
    let cxx_name = format!("{}-clang++", target.cargo_triple);

    if find_wrapper(&bin_dir, &cc_name).is_none() {
        let min_ios = target
            .min_os_version
            .clone()
            .unwrap_or_else(|| xios::splat::DEFAULT_MIN_IOS.to_string());
        xios::splat::run_splat(&xios::splat::SplatOptions {
            from: opts.apple_sdk.clone(),
            output_dir: output_dir.clone(),
            min_ios,
            include_simulator: target.is_ios_simulator(),
            clang_bin: Some(llvm.clang.clone()),
            verbose: false,
        })?;
    }

    let sdk_name = if target.is_ios_simulator() {
        "iPhoneSimulator.sdk"
    } else {
        "iPhoneOS.sdk"
    };
    let sdk_dir = output_dir.join(sdk_name);
    let cc = find_wrapper(&bin_dir, &cc_name)
        .ok_or_else(|| format!("missing xios wrapper `{cc_name}` in {}", bin_dir.display()))?;
    let cxx = find_wrapper(&bin_dir, &cxx_name).unwrap_or_else(|| cc.clone());
    Ok(build_env(
        target,
        cc.clone(),
        cxx,
        llvm.ar.clone(),
        llvm.ranlib.clone(),
        cc,
        Some(sdk_dir),
        format!("xllvm {} + xios ({sdk_name})", llvm.version),
    ))
}

fn prepare_android_llvm(
    target: &TargetSpec,
    opts: &ToolchainOptions,
    llvm: &xcompiler::xllvm::LlvmToolchain,
) -> Result<ToolchainEnv, String> {
    let api_level = target.android_api.unwrap_or(xdroid::ndk::DEFAULT_API_LEVEL);
    let cache_dir = xdroid::splat::default_cache_dir();
    let output_dir = xdroid::splat::default_splat_dir(&cache_dir);
    let bin_dir = output_dir.join("bin");
    let clang_prefix = if target.cargo_triple == "armv7-linux-androideabi" {
        "armv7a-linux-androideabi"
    } else {
        target.cargo_triple.as_str()
    };
    let cc_name = format!("{clang_prefix}{api_level}-clang");
    let cxx_name = format!("{clang_prefix}{api_level}-clang++");

    if find_wrapper(&bin_dir, &cc_name).is_none() {
        xdroid::splat::run_splat(&xdroid::splat::SplatOptions {
            ndk_version: xdroid::ndk::DEFAULT_NDK_VERSION.to_string(),
            api_level,
            output_dir: output_dir.clone(),
            cache_dir,
            clang_bin: Some(llvm.clang.clone()),
            accept_license: opts.accept_android_license
                || env::var("XDROID_ACCEPT_LICENSE").is_ok(),
            verbose: false,
        })?;
    }

    let cc = find_wrapper(&bin_dir, &cc_name).ok_or_else(|| {
        format!(
            "missing xdroid wrapper `{cc_name}` in {}",
            bin_dir.display()
        )
    })?;
    let cxx = find_wrapper(&bin_dir, &cxx_name).unwrap_or_else(|| cc.clone());
    Ok(build_env(
        target,
        cc.clone(),
        cxx,
        llvm.ar.clone(),
        llvm.ranlib.clone(),
        cc,
        None,
        format!("xllvm {} + xdroid (API {api_level})", llvm.version),
    ))
}

fn prepare_ohos_llvm(
    target: &TargetSpec,
    opts: &ToolchainOptions,
    llvm: &xcompiler::xllvm::LlvmToolchain,
) -> Result<ToolchainEnv, String> {
    let cache_dir = xohos::splat::default_cache_dir();
    let output_dir = xohos::splat::default_splat_dir(&cache_dir);
    let bin_dir = output_dir.join("bin");
    let cc_name = format!("{}-clang", target.cargo_triple);
    let cxx_name = format!("{}-clang++", target.cargo_triple);

    if find_wrapper(&bin_dir, &cc_name).is_none() {
        xohos::splat::run_splat(&xohos::splat::SplatOptions {
            version: xohos::sdk::DEFAULT_OHOS_VERSION.to_string(),
            from: opts.ohos_sdk.clone(),
            output_dir: output_dir.clone(),
            cache_dir,
            clang_bin: Some(llvm.clang.clone()),
            verbose: false,
        })?;
    }

    let cc = find_wrapper(&bin_dir, &cc_name)
        .ok_or_else(|| format!("missing xohos wrapper `{cc_name}` in {}", bin_dir.display()))?;
    let cxx = find_wrapper(&bin_dir, &cxx_name).unwrap_or_else(|| cc.clone());
    Ok(build_env(
        target,
        cc.clone(),
        cxx,
        llvm.ar.clone(),
        llvm.ranlib.clone(),
        cc,
        None,
        format!(
            "xllvm {} + xohos ({})",
            llvm.version,
            xohos::sdk::DEFAULT_OHOS_VERSION
        ),
    ))
}

fn prepare_windows_llvm(
    target: &TargetSpec,
    opts: &ToolchainOptions,
    llvm: &xcompiler::xllvm::LlvmToolchain,
) -> Result<ToolchainEnv, String> {
    let win_target = xwindows::target::WindowsTarget::parse(&target.cargo_triple)?;
    let mut splat_opts = xwindows::splat::SplatOptions::for_target(win_target);
    if let Some(dir) = &opts.msvc_sdk {
        splat_opts.output_dir = dir.clone();
    }
    splat_opts.clang_bin = Some(llvm.clang.clone());
    splat_opts.accept_license =
        opts.accept_ms_license || env::var("XWINDOWS_ACCEPT_LICENSE").is_ok();

    let bin_dir = splat_opts.output_dir.join("bin");
    let is_msvc = target.env == TargetEnv::Msvc;
    let primary_wrapper = if is_msvc {
        format!("{}-clang-cl", target.cargo_triple)
    } else {
        format!("{}-clang", target.cargo_triple)
    };

    if find_wrapper(&bin_dir, &primary_wrapper).is_none() {
        xwindows::splat::run_splat(&splat_opts)?;
    }

    if is_msvc {
        let cc = find_wrapper(&bin_dir, &primary_wrapper).ok_or_else(|| {
            format!(
                "missing xwindows wrapper `{primary_wrapper}` in {}",
                bin_dir.display()
            )
        })?;
        let linker_name = format!("{}-lld-link", target.cargo_triple);
        let linker = find_wrapper(&bin_dir, &linker_name).unwrap_or_else(|| llvm.lld.clone());
        let llvm_lib = llvm.root.join("bin").join(if cfg!(windows) {
            "llvm-lib.exe"
        } else {
            "llvm-lib"
        });
        let ar = if llvm_lib.is_file() {
            Some(llvm_lib)
        } else {
            llvm.ar.clone()
        };
        Ok(build_env(
            target,
            cc.clone(),
            cc,
            ar,
            None,
            linker,
            None,
            format!("xllvm {} + xwindows (MSVC)", llvm.version),
        ))
    } else {
        let cc = find_wrapper(&bin_dir, &primary_wrapper).ok_or_else(|| {
            format!(
                "missing xwindows wrapper `{primary_wrapper}` in {}",
                bin_dir.display()
            )
        })?;
        let cxx_name = format!("{}-clang++", target.cargo_triple);
        let cxx = find_wrapper(&bin_dir, &cxx_name).unwrap_or_else(|| cc.clone());
        Ok(build_env(
            target,
            cc.clone(),
            cxx,
            llvm.ar.clone(),
            llvm.ranlib.clone(),
            cc,
            None,
            format!("xllvm {} + xwindows (MinGW/UCRT)", llvm.version),
        ))
    }
}

fn cmake_path(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

/// Renders a CMake toolchain file (`-DCMAKE_TOOLCHAIN_FILE=...`) for `target` and `tc`.
pub fn render_cmake_toolchain(target: &TargetSpec, tc: &ToolchainEnv) -> String {
    let mut lines = vec![
        format!("# Generated by xforge for {}", target),
        "set(CMAKE_TRY_COMPILE_TARGET_TYPE STATIC_LIBRARY)".to_string(),
    ];

    if let Some(inner) = &target.inner {
        if let Some(sys) = inner.cmake_system_name() {
            lines.push(format!("set(CMAKE_SYSTEM_NAME \"{sys}\")"));
        }
        if let Some(proc) = inner.cmake_system_processor() {
            lines.push(format!("set(CMAKE_SYSTEM_PROCESSOR \"{proc}\")"));
        }
        if let Some(apple_arch) = inner.apple_arch() {
            lines.push(format!("set(CMAKE_OSX_ARCHITECTURES \"{apple_arch}\")"));
        }
    }

    if let Some(cc) = &tc.cc {
        lines.push(format!("set(CMAKE_C_COMPILER \"{}\")", cmake_path(cc)));
    }
    if let Some(cxx) = &tc.cxx {
        lines.push(format!("set(CMAKE_CXX_COMPILER \"{}\")", cmake_path(cxx)));
    }
    if let Some(ar) = &tc.ar {
        lines.push(format!("set(CMAKE_AR \"{}\")", cmake_path(ar)));
    }
    if let Some(ranlib) = &tc.ranlib {
        lines.push(format!("set(CMAKE_RANLIB \"{}\")", cmake_path(ranlib)));
    }
    if let Some(sdkroot) = &tc.sdkroot {
        lines.push(format!(
            "set(CMAKE_OSX_SYSROOT \"{}\")",
            cmake_path(sdkroot)
        ));
    }

    lines.push("set(CMAKE_FIND_ROOT_PATH_MODE_PROGRAM NEVER)".to_string());
    lines.push("set(CMAKE_FIND_ROOT_PATH_MODE_LIBRARY ONLY)".to_string());
    lines.push("set(CMAKE_FIND_ROOT_PATH_MODE_INCLUDE ONLY)".to_string());
    lines.push("set(CMAKE_FIND_ROOT_PATH_MODE_PACKAGE ONLY)".to_string());
    lines.push(String::new());
    lines.join("\n")
}

/// Writes a CMake toolchain file to `path`.
pub fn write_cmake_toolchain_file(
    target: &TargetSpec,
    tc: &ToolchainEnv,
    path: &Path,
) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    let content = render_cmake_toolchain(target, tc);
    fs::write(path, content).map_err(|e| format!("failed to write {}: {e}", path.display()))
}

/// Renders a Meson `--cross-file` INI document for `target` and `tc`.
pub fn render_meson_cross_file(target: &TargetSpec, tc: &ToolchainEnv) -> String {
    let mut lines = vec![
        format!("# Generated by xforge for {}", target),
        "[binaries]".to_string(),
    ];
    if let Some(cc) = &tc.cc {
        lines.push(format!("c = '{}'", cmake_path(cc)));
    }
    if let Some(cxx) = &tc.cxx {
        lines.push(format!("cpp = '{}'", cmake_path(cxx)));
    }
    if let Some(ar) = &tc.ar {
        lines.push(format!("ar = '{}'", cmake_path(ar)));
    }
    if let Some(ranlib) = &tc.ranlib {
        lines.push(format!("ranlib = '{}'", cmake_path(ranlib)));
    }

    lines.push(String::new());
    lines.push("[host_machine]".to_string());
    if let Some(inner) = &target.inner {
        let system = match target.os {
            TargetOs::Linux | TargetOs::Ohos => "linux",
            TargetOs::Android => "android",
            TargetOs::MacOs | TargetOs::Ios => "darwin",
            TargetOs::Windows => "windows",
            _ => inner.os().as_str(),
        };
        let cpu_family = inner.rust_cfg().arch;
        let endian = match inner.endian() {
            Endianness::Little => "little",
            Endianness::Big => "big",
        };
        lines.push(format!("system = '{system}'"));
        lines.push(format!("cpu_family = '{cpu_family}'"));
        lines.push(format!("cpu = '{}'", inner.rust_cfg().arch));
        lines.push(format!("endian = '{endian}'"));
    }
    lines.push(String::new());
    lines.join("\n")
}

/// Writes a Meson cross-file to `path`.
pub fn write_meson_cross_file(
    target: &TargetSpec,
    tc: &ToolchainEnv,
    path: &Path,
) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    let content = render_meson_cross_file(target, tc);
    fs::write(path, content).map_err(|e| format!("failed to write {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_cmake_and_meson_files_with_xtarget_metadata() {
        let target = TargetSpec::parse("aarch64-unknown-linux-gnu.2.31");
        let tc = build_env(
            &target,
            PathBuf::from("/opt/xlinux/bin/aarch64-unknown-linux-gnu-clang"),
            PathBuf::from("/opt/xlinux/bin/aarch64-unknown-linux-gnu-clang++"),
            Some(PathBuf::from("/opt/xllvm/bin/llvm-ar")),
            None,
            PathBuf::from("/opt/xlinux/bin/aarch64-unknown-linux-gnu-clang"),
            None,
            "test".to_string(),
        );

        let cmake = render_cmake_toolchain(&target, &tc);
        assert!(cmake.contains("set(CMAKE_SYSTEM_NAME \"Linux\")"));
        assert!(cmake.contains("set(CMAKE_SYSTEM_PROCESSOR \"aarch64\")"));
        assert!(cmake.contains("aarch64-unknown-linux-gnu-clang"));

        let meson = render_meson_cross_file(&target, &tc);
        assert!(meson.contains("system = 'linux'"));
        assert!(meson.contains("cpu_family = 'aarch64'"));
        assert!(meson.contains("endian = 'little'"));

        let vars = tc.generic_vars(&target);
        assert_eq!(vars.get("GOOS").map(String::as_str), Some("linux"));
        assert_eq!(vars.get("GOARCH").map(String::as_str), Some("arm64"));
        assert_eq!(vars.get("CGO_ENABLED").map(String::as_str), Some("1"));
        assert!(vars.contains_key("CC"));
    }

    #[test]
    fn cargo_vars_do_not_leak_global_sdkroot() {
        let target = TargetSpec::parse("aarch64-apple-ios");
        let tc = build_env(
            &target,
            PathBuf::from("/opt/xios/bin/aarch64-apple-ios-clang"),
            PathBuf::from("/opt/xios/bin/aarch64-apple-ios-clang++"),
            Some(PathBuf::from("/opt/xllvm/bin/llvm-ar")),
            None,
            PathBuf::from("/opt/xios/bin/aarch64-apple-ios-clang"),
            Some(PathBuf::from("/opt/xios/iPhoneOS.sdk")),
            "test-ios".to_string(),
        );

        assert!(!tc.vars.contains_key("SDKROOT"));
        assert_eq!(
            tc.generic_vars(&target).get("SDKROOT").map(String::as_str),
            Some("/opt/xios/iPhoneOS.sdk")
        );
    }
}
