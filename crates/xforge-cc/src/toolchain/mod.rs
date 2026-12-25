//! Target toolchain orchestration powered by [`xcompiler`] (`xllvm` + `xgcc`)
//! and [`xsysroot`] (`resolve_sysroot` + `plan_sysroot_provider`).

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use xcompiler::{CompilerBackend, ResolveOptions, ResolvedCompiler, resolve_compiler};
use xsysroot::{
    ResolveOptions as SysrootResolveOptions, SysrootProvider, plan_sysroot_provider,
    resolve_sysroot, xlinux,
};
use xtarget::{Endianness, TargetOs as XTargetOs};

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
    pub strip: Option<PathBuf>,
    pub nm: Option<PathBuf>,
    pub objcopy: Option<PathBuf>,
    pub rc: Option<PathBuf>,
    pub windres: Option<PathBuf>,
    pub sysroot: Option<PathBuf>,
    pub sdkroot: Option<PathBuf>,
    pub ldflags: Option<String>,
    pub llvm_bin_dir: Option<PathBuf>,
}

impl ToolchainEnv {
    /// Returns a full environment map suitable for generic commands (`xforge run`,
    /// `xforge env`, `xforge go`, Make/Autotools, Python/Node native builds) by
    /// adding bare `CC`/`CXX`/`AR`/`RANLIB`/`STRIP`/`NM`/`OBJCOPY`/`RC`/`WINDRES`,
    /// `CFLAGS`/`CXXFLAGS`/`LDFLAGS`, `PKG_CONFIG_*`, `CC_FOR_BUILD`/`HOST_CC`,
    /// and Go CGO vars.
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
        if let Some(strip) = &self.strip {
            out.insert("STRIP".to_string(), strip.display().to_string());
        }
        if let Some(nm) = &self.nm {
            out.insert("NM".to_string(), nm.display().to_string());
        }
        if let Some(objcopy) = &self.objcopy {
            out.insert("OBJCOPY".to_string(), objcopy.display().to_string());
        }
        if let Some(rc) = &self.rc {
            out.insert("RC".to_string(), rc.display().to_string());
        }
        if let Some(windres) = self.windres.as_ref().or(self.rc.as_ref()) {
            out.insert("WINDRES".to_string(), windres.display().to_string());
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
        if let Some(ldflags) = self
            .vars
            .get(&format!("LDFLAGS_{lower}"))
            .or(self.ldflags.as_ref())
        {
            out.insert("LDFLAGS".to_string(), ldflags.clone());
        }

        if self.cc.is_some() {
            out.insert("PKG_CONFIG_ALLOW_CROSS".to_string(), "1".to_string());
            if let Some(sysroot) = &self.sysroot {
                out.insert(
                    "PKG_CONFIG_SYSROOT_DIR".to_string(),
                    sysroot.display().to_string(),
                );
            }
            if let Some(host_cc) = detect_host_cc() {
                out.insert("CC_FOR_BUILD".to_string(), host_cc.clone());
                out.insert("HOST_CC".to_string(), host_cc);
            }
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

impl ToolchainOptions {
    /// Converts `ToolchainOptions` into CLI flags suitable for forwarding to child `xforge` processes.
    pub fn to_cli_args(&self) -> Vec<String> {
        let mut args = Vec::new();
        match self.backend {
            CompilerBackend::Llvm => {}
            CompilerBackend::Gcc => {
                args.push("--backend".to_string());
                args.push("gcc".to_string());
            }
        }
        if self.fallback {
            args.push("--fallback".to_string());
        }
        if let Some(ver) = &self.llvm_version {
            args.push("--llvm-version".to_string());
            args.push(ver.clone());
        }
        if let Some(p) = &self.apple_sdk {
            args.push("--apple-sdk".to_string());
            args.push(p.display().to_string());
        }
        if let Some(p) = &self.msvc_sdk {
            args.push("--msvc-sdk".to_string());
            args.push(p.display().to_string());
        }
        if let Some(p) = &self.android_ndk {
            args.push("--android-ndk".to_string());
            args.push(p.display().to_string());
        }
        if let Some(p) = &self.ohos_sdk {
            args.push("--ohos-sdk".to_string());
            args.push(p.display().to_string());
        }
        if let Some(p) = &self.sysroot {
            args.push("--sysroot".to_string());
            args.push(p.display().to_string());
        }
        if self.accept_ms_license {
            args.push("--accept-ms-license".to_string());
        }
        if self.accept_apple_license {
            args.push("--accept-apple-license".to_string());
        }
        if self.accept_android_license {
            args.push("--accept-android-license".to_string());
        }
        args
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

fn find_llvm_tool(llvm_root: &Path, name: &str) -> Option<PathBuf> {
    let exe = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    let candidate = llvm_root.join("bin").join(exe);
    candidate.is_file().then_some(candidate)
}

/// Checks whether an existing `xsysroot` wrapper script references a different LLVM
/// binary directory than `expected_clang` (e.g. stale `/usr/bin/clang` or another
/// `--llvm-version`). Returns `false` if the wrapper already matches or is not a script.
fn wrapper_points_to_different_clang(wrapper: &Path, expected_clang: &Path) -> bool {
    let Ok(contents) = fs::read_to_string(wrapper) else {
        return false;
    };
    let Some(expected_bin_dir) = expected_clang.parent() else {
        return false;
    };
    let expected_dir_str = expected_bin_dir.display().to_string();
    !contents.contains(&expected_dir_str)
}

fn find_sibling_tool(tool_path: &Path, suffix: &str) -> Option<PathBuf> {
    let parent = tool_path.parent()?;
    let file_name = tool_path.file_name()?.to_str()?;
    let stem = file_name.strip_suffix(".exe").unwrap_or(file_name);
    let prefix = stem.strip_suffix("gcc").unwrap_or("");
    let exe = if cfg!(windows) { ".exe" } else { "" };
    let candidate = parent.join(format!("{prefix}{suffix}{exe}"));
    candidate.is_file().then_some(candidate)
}

fn detect_host_cc() -> Option<String> {
    if let Ok(cc) = env::var("CC_FOR_BUILD")
        && !cc.is_empty()
    {
        return Some(cc);
    }
    if let Ok(cc) = env::var("HOST_CC")
        && !cc.is_empty()
    {
        return Some(cc);
    }
    let candidates: &[&str] = if cfg!(windows) {
        &["cl.exe", "clang.exe", "gcc.exe"]
    } else {
        &["/usr/bin/cc", "/usr/bin/clang", "/usr/bin/gcc"]
    };
    for c in candidates {
        if Path::new(c).is_file() {
            return Some((*c).to_string());
        }
    }
    if let Some(path_var) = env::var_os("PATH") {
        let names: &[&str] = if cfg!(windows) {
            &["cl.exe", "clang.exe", "gcc.exe"]
        } else {
            &["cc", "clang", "gcc"]
        };
        for dir in env::split_paths(&path_var) {
            for name in names {
                let p = dir.join(name);
                if p.is_file() {
                    return Some(p.display().to_string());
                }
            }
        }
    }
    Some(if cfg!(windows) { "cl" } else { "cc" }.to_string())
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
        strip: None,
        nm: None,
        objcopy: None,
        rc: None,
        windres: None,
        sysroot: None,
        sdkroot,
        ldflags: None,
        llvm_bin_dir: None,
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
    tc.strip = find_sibling_tool(&gcc.gcc, "strip");
    tc.nm = find_sibling_tool(&gcc.gcc, "nm");
    tc.objcopy = find_sibling_tool(&gcc.gcc, "objcopy");

    let lower = target.env_lower();
    if let Some(sysroot) = &opts.sysroot {
        let flag = format!("--sysroot={}", sysroot.display());
        tc.vars.insert(format!("CFLAGS_{lower}"), flag.clone());
        tc.vars.insert(format!("CXXFLAGS_{lower}"), flag.clone());
        tc.sysroot = Some(sysroot.clone());
        tc.ldflags = Some(flag);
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
        tc.vars.insert(format!("CXXFLAGS_{lower}"), flag.clone());
        tc.sysroot = Some(sysroot_dir);
        tc.ldflags = Some(flag);
        tc.summary.push_str(&format!(" + xlinux glibc {glibc}"));
    }

    Ok(tc)
}

fn attach_llvm_binutils(
    tc: &mut ToolchainEnv,
    target: &TargetSpec,
    llvm: &xcompiler::xllvm::LlvmToolchain,
) {
    tc.strip = find_llvm_tool(&llvm.root, "llvm-strip");
    tc.nm = find_llvm_tool(&llvm.root, "llvm-nm");
    tc.objcopy = llvm
        .objcopy
        .clone()
        .or_else(|| find_llvm_tool(&llvm.root, "llvm-objcopy"));
    if target.os == TargetOs::Windows {
        let rc = find_llvm_tool(&llvm.root, "llvm-rc");
        let windres = find_llvm_tool(&llvm.root, "llvm-windres");
        tc.rc = rc.clone().or_else(|| windres.clone());
        tc.windres = windres.or(rc);
    }
    tc.llvm_bin_dir = Some(llvm.root.join("bin"));
}

fn prepare_llvm_env(
    target: &TargetSpec,
    opts: &ToolchainOptions,
    llvm: &xcompiler::xllvm::LlvmToolchain,
) -> Result<ToolchainEnv, String> {
    let target_str = target.to_string();
    let (parsed, provider) = plan_sysroot_provider(&target_str)?;

    if provider == SysrootProvider::None {
        let llvm_triple = parsed.llvm_triple().into_owned();
        let linker = match parsed.os() {
            XTargetOs::WasmFreestanding | XTargetOs::Wasi | XTargetOs::Emscripten => {
                find_llvm_tool(&llvm.root, "wasm-ld").unwrap_or_else(|| llvm.lld.clone())
            }
            XTargetOs::Uefi => {
                find_llvm_tool(&llvm.root, "lld-link").unwrap_or_else(|| llvm.lld.clone())
            }
            _ => llvm.clang.clone(),
        };
        let mut tc = build_env(
            target,
            llvm.clang.clone(),
            llvm.clangxx.clone(),
            llvm.ar.clone(),
            llvm.ranlib.clone(),
            linker,
            None,
            format!("xllvm {} ({})", llvm.version, llvm.clang.display()),
        );
        let lower = target.env_lower();
        let flag = format!("--target={llvm_triple}");
        tc.vars.insert(format!("CFLAGS_{lower}"), flag.clone());
        tc.vars.insert(format!("CXXFLAGS_{lower}"), flag.clone());
        tc.ldflags = Some(flag);
        attach_llvm_binutils(&mut tc, target, llvm);
        return Ok(tc);
    }

    let sysroot_opts = SysrootResolveOptions {
        clang_bin: Some(llvm.clang.clone()),
        apple_sdk: opts.apple_sdk.clone(),
        msvc_sdk: opts.msvc_sdk.clone(),
        android_ndk: opts.android_ndk.clone(),
        ohos_sdk: opts.ohos_sdk.clone(),
        sysroot: opts.sysroot.clone(),
        accept_ms_license: opts.accept_ms_license,
        accept_apple_license: opts.accept_apple_license,
        accept_android_license: opts.accept_android_license,
        ..SysrootResolveOptions::default()
    };

    let mut resolved = resolve_sysroot(&target_str, &sysroot_opts)?;
    if wrapper_points_to_different_clang(&resolved.cc, &llvm.clang) {
        let _ = fs::remove_file(&resolved.cc);
        if let Some(cxx) = &resolved.cxx {
            let _ = fs::remove_file(cxx);
        }
        if let Some(linker) = &resolved.linker
            && linker != &resolved.cc
        {
            let _ = fs::remove_file(linker);
        }
        resolved = resolve_sysroot(&target_str, &sysroot_opts)?;
    }
    let is_msvc = target.os == TargetOs::Windows && target.env == TargetEnv::Msvc;
    let ar = if is_msvc {
        find_llvm_tool(&llvm.root, "llvm-lib").or_else(|| llvm.ar.clone())
    } else {
        llvm.ar.clone()
    };
    let ranlib = if is_msvc { None } else { llvm.ranlib.clone() };
    let cxx = resolved.cxx.unwrap_or_else(|| resolved.cc.clone());
    let linker = resolved.linker.unwrap_or_else(|| {
        if is_msvc {
            llvm.lld.clone()
        } else {
            resolved.cc.clone()
        }
    });

    let mut tc = build_env(
        target,
        resolved.cc,
        cxx,
        ar,
        ranlib,
        linker,
        resolved.sdkroot.clone(),
        format!("xllvm {} + {}", llvm.version, resolved.summary),
    );
    tc.sysroot = Some(resolved.sysroot_dir.clone());
    tc.ldflags = if let Some(sdkroot) = &resolved.sdkroot {
        Some(format!("-isysroot {}", sdkroot.display()))
    } else if is_msvc {
        None
    } else {
        Some(format!("--sysroot={}", resolved.sysroot_dir.display()))
    };
    attach_llvm_binutils(&mut tc, target, llvm);
    Ok(tc)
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
    if target.os == TargetOs::Windows
        && let Some(rc) = &tc.rc
    {
        lines.push(format!("set(CMAKE_RC_COMPILER \"{}\")", cmake_path(rc)));
    }

    let is_msvc = target.os == TargetOs::Windows && target.env == TargetEnv::Msvc;
    if let Some(sdkroot) = &tc.sdkroot {
        lines.push(format!(
            "set(CMAKE_OSX_SYSROOT \"{}\")",
            cmake_path(sdkroot)
        ));
    } else if !is_msvc && let Some(sysroot) = &tc.sysroot {
        lines.push(format!("set(CMAKE_SYSROOT \"{}\")", cmake_path(sysroot)));
    }

    let lower = target.env_lower();
    if let Some(cflags) = tc.vars.get(&format!("CFLAGS_{lower}")) {
        lines.push(format!("set(CMAKE_C_FLAGS_INIT \"{cflags}\")"));
    }
    if let Some(cxxflags) = tc.vars.get(&format!("CXXFLAGS_{lower}")) {
        lines.push(format!("set(CMAKE_CXX_FLAGS_INIT \"{cxxflags}\")"));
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
    if let Some(strip) = &tc.strip {
        lines.push(format!("strip = '{}'", cmake_path(strip)));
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
        let mut tc = build_env(
            &target,
            PathBuf::from("/opt/xlinux/bin/aarch64-unknown-linux-gnu-clang"),
            PathBuf::from("/opt/xlinux/bin/aarch64-unknown-linux-gnu-clang++"),
            Some(PathBuf::from("/opt/xllvm/bin/llvm-ar")),
            Some(PathBuf::from("/opt/xllvm/bin/llvm-ranlib")),
            PathBuf::from("/opt/xlinux/bin/aarch64-unknown-linux-gnu-clang"),
            None,
            "test".to_string(),
        );
        tc.sysroot = Some(PathBuf::from("/opt/xlinux/sysroot"));
        tc.strip = Some(PathBuf::from("/opt/xllvm/bin/llvm-strip"));
        tc.nm = Some(PathBuf::from("/opt/xllvm/bin/llvm-nm"));
        tc.objcopy = Some(PathBuf::from("/opt/xllvm/bin/llvm-objcopy"));
        tc.ldflags = Some("--sysroot=/opt/xlinux/sysroot".to_string());
        tc.vars.insert(
            "CFLAGS_aarch64_unknown_linux_gnu".to_string(),
            "--target=aarch64-unknown-linux-gnu".to_string(),
        );
        tc.vars.insert(
            "CXXFLAGS_aarch64_unknown_linux_gnu".to_string(),
            "--target=aarch64-unknown-linux-gnu".to_string(),
        );

        let cmake = render_cmake_toolchain(&target, &tc);
        assert!(cmake.contains("set(CMAKE_SYSTEM_NAME \"Linux\")"));
        assert!(cmake.contains("set(CMAKE_SYSTEM_PROCESSOR \"aarch64\")"));
        assert!(cmake.contains("set(CMAKE_SYSROOT \"/opt/xlinux/sysroot\")"));
        assert!(cmake.contains("set(CMAKE_C_FLAGS_INIT \"--target=aarch64-unknown-linux-gnu\")"));
        assert!(cmake.contains("set(CMAKE_CXX_FLAGS_INIT \"--target=aarch64-unknown-linux-gnu\")"));
        assert!(cmake.contains("aarch64-unknown-linux-gnu-clang"));

        let meson = render_meson_cross_file(&target, &tc);
        assert!(meson.contains("system = 'linux'"));
        assert!(meson.contains("cpu_family = 'aarch64'"));
        assert!(meson.contains("endian = 'little'"));
        assert!(meson.contains("strip = '/opt/xllvm/bin/llvm-strip'"));

        let vars = tc.generic_vars(&target);
        assert_eq!(vars.get("GOOS").map(String::as_str), Some("linux"));
        assert_eq!(vars.get("GOARCH").map(String::as_str), Some("arm64"));
        assert_eq!(vars.get("CGO_ENABLED").map(String::as_str), Some("1"));
        assert_eq!(
            vars.get("LDFLAGS").map(String::as_str),
            Some("--sysroot=/opt/xlinux/sysroot")
        );
        assert_eq!(
            vars.get("STRIP").map(String::as_str),
            Some("/opt/xllvm/bin/llvm-strip")
        );
        assert_eq!(
            vars.get("NM").map(String::as_str),
            Some("/opt/xllvm/bin/llvm-nm")
        );
        assert_eq!(
            vars.get("OBJCOPY").map(String::as_str),
            Some("/opt/xllvm/bin/llvm-objcopy")
        );
        assert_eq!(
            vars.get("PKG_CONFIG_ALLOW_CROSS").map(String::as_str),
            Some("1")
        );
        assert_eq!(
            vars.get("PKG_CONFIG_SYSROOT_DIR").map(String::as_str),
            Some("/opt/xlinux/sysroot")
        );
        assert!(vars.contains_key("CC_FOR_BUILD"));
        assert!(vars.contains_key("HOST_CC"));
        assert!(vars.contains_key("CC"));
    }

    #[test]
    fn renders_windows_rc_compiler_and_windres_vars() {
        let target = TargetSpec::parse("x86_64-pc-windows-msvc");
        let mut tc = build_env(
            &target,
            PathBuf::from("/opt/xwindows/bin/x86_64-pc-windows-msvc-clang-cl"),
            PathBuf::from("/opt/xwindows/bin/x86_64-pc-windows-msvc-clang-cl"),
            Some(PathBuf::from("/opt/xllvm/bin/llvm-lib")),
            None,
            PathBuf::from("/opt/xwindows/bin/x86_64-pc-windows-msvc-lld-link"),
            None,
            "test".to_string(),
        );
        tc.rc = Some(PathBuf::from("/opt/xllvm/bin/llvm-rc"));
        tc.windres = Some(PathBuf::from("/opt/xllvm/bin/llvm-windres"));

        let cmake = render_cmake_toolchain(&target, &tc);
        assert!(cmake.contains("set(CMAKE_RC_COMPILER \"/opt/xllvm/bin/llvm-rc\")"));
        assert!(!cmake.contains("CMAKE_SYSROOT"));

        let vars = tc.generic_vars(&target);
        assert_eq!(
            vars.get("RC").map(String::as_str),
            Some("/opt/xllvm/bin/llvm-rc")
        );
        assert_eq!(
            vars.get("WINDRES").map(String::as_str),
            Some("/opt/xllvm/bin/llvm-windres")
        );
    }

    #[test]
    fn cargo_vars_do_not_leak_global_cc_or_sdkroot() {
        let target = TargetSpec::parse("aarch64-apple-darwin");
        let tc = build_env(
            &target,
            PathBuf::from("/opt/xmac/bin/aarch64-apple-darwin-clang"),
            PathBuf::from("/opt/xmac/bin/aarch64-apple-darwin-clang++"),
            Some(PathBuf::from("/opt/xllvm/bin/llvm-ar")),
            None,
            PathBuf::from("/opt/xmac/bin/aarch64-apple-darwin-clang"),
            Some(PathBuf::from("/opt/xmac/MacOSX.sdk")),
            "test".to_string(),
        );
        assert!(!tc.vars.contains_key("CC"));
        assert!(!tc.vars.contains_key("CXX"));
        assert!(!tc.vars.contains_key("SDKROOT"));
        assert!(tc.vars.contains_key("CC_aarch64_apple_darwin"));
        assert!(
            tc.vars
                .contains_key("CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER")
        );

        let generic = tc.generic_vars(&target);
        assert_eq!(
            generic.get("SDKROOT").map(String::as_str),
            Some("/opt/xmac/MacOSX.sdk")
        );
    }
}
