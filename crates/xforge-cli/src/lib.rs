//! `xforge` CLI dispatcher.
//!
//! Operates in two modes:
//! - **Multicall proxy mode**: when invoked via a symlink/copy such as `xforge-clang` or
//!   `xforge-clang-cl`, immediately forwards the compilation/linking invocation to the
//!   configured cross-toolchain backend.
//! - **Build orchestrator mode**: parses CLI flags and dispatches to `build` (Cargo/Rust),
//!   `cmake` (CMake C/C++), `go` (Go + CGO), `run` (any command with injected toolchain env),
//!   `env` (export shell / GitHub Actions env / CMake toolchain / Meson cross-file), and `c-lib`.

use std::env;
use std::path::PathBuf;
use std::process::{Command, ExitCode};

use xforge_cc::{
    TargetSpec, ToolchainOptions, prepare_toolchain, proxy, write_cmake_toolchain_file,
    write_meson_cross_file, xcompiler::CompilerBackend,
};

fn print_usage() {
    eprintln!(
        "xforge {}\n\n\
         Usage:\n  \
           xforge build [OPTIONS] [-- <CARGO_ARGS>...]\n  \
           xforge cmake [OPTIONS] [-- <CMAKE_ARGS>...]\n  \
           xforge go    [OPTIONS] [-- <GO_ARGS>...]\n  \
           xforge run   [OPTIONS] -- <COMMAND> [ARGS...]\n  \
           xforge env   [OPTIONS]\n  \
           xforge c-lib [OPTIONS]\n\n\
         Common Toolchain Options:\n  \
           -t, --target <TRIPLE>     Target triple (repeatable; supports qualifiers e.g. x86_64-unknown-linux-gnu.2.31)\n  \
           -C, --dir <PATH>          Project directory (default: current directory)\n  \
           --backend <llvm|gcc>      Preferred compiler backend (default: llvm)\n  \
           --fallback                Allow fallback to the alternate compiler backend (default: strict)\n  \
           --llvm-version <VER>      Override managed LLVM version\n  \
           --apple-sdk <PATH>        Custom macOS/iOS SDK or Xcode path\n  \
           --accept-apple-license    Accept Apple license to auto-fetch macOS SDK via xmac\n  \
           --msvc-sdk <PATH>         Windows MSVC sysroot override\n  \
           --accept-ms-license       Accept Microsoft license to auto-fetch MSVC SDK via xwindows\n  \
           --android-ndk <PATH>      Android NDK root path\n  \
           --accept-android-license  Accept Android SDK license to auto-fetch sysroot via xdroid\n  \
           --ohos-sdk <PATH>         OpenHarmony SDK archive path for xohos\n  \
           --sysroot <PATH>          Generic sysroot override\n  \
           --release                 Build artifacts in release mode\n  \
           -h, --help                Show this help",
        env!("CARGO_PKG_VERSION")
    );
}

/// Attempts to consume a shared toolchain option from `arg` + `args`.
/// Returns `Ok(true)` if consumed, `Ok(false)` if not a shared option, or `Err(msg)` on bad value.
fn try_parse_toolchain_flag(
    arg: &str,
    args: &mut impl Iterator<Item = String>,
    opts: &mut ToolchainOptions,
) -> Result<bool, String> {
    match arg {
        "--fallback" => {
            opts.fallback = true;
            Ok(true)
        }
        "--accept-apple-license" => {
            opts.accept_apple_license = true;
            Ok(true)
        }
        "--accept-ms-license" => {
            opts.accept_ms_license = true;
            Ok(true)
        }
        "--accept-android-license" => {
            opts.accept_android_license = true;
            Ok(true)
        }
        "--backend" => {
            let val = args
                .next()
                .ok_or_else(|| format!("missing value for {arg}"))?;
            opts.backend = CompilerBackend::parse(&val)?;
            Ok(true)
        }
        "--llvm-version" => {
            let val = args
                .next()
                .ok_or_else(|| format!("missing value for {arg}"))?;
            opts.llvm_version = Some(val);
            Ok(true)
        }
        "--apple-sdk" => {
            let val = args
                .next()
                .ok_or_else(|| format!("missing value for {arg}"))?;
            opts.apple_sdk = Some(PathBuf::from(val));
            Ok(true)
        }
        "--msvc-sdk" => {
            let val = args
                .next()
                .ok_or_else(|| format!("missing value for {arg}"))?;
            opts.msvc_sdk = Some(PathBuf::from(val));
            Ok(true)
        }
        "--android-ndk" => {
            let val = args
                .next()
                .ok_or_else(|| format!("missing value for {arg}"))?;
            opts.android_ndk = Some(PathBuf::from(val));
            Ok(true)
        }
        "--ohos-sdk" => {
            let val = args
                .next()
                .ok_or_else(|| format!("missing value for {arg}"))?;
            opts.ohos_sdk = Some(PathBuf::from(val));
            Ok(true)
        }
        "--sysroot" => {
            let val = args
                .next()
                .ok_or_else(|| format!("missing value for {arg}"))?;
            opts.sysroot = Some(PathBuf::from(val));
            Ok(true)
        }
        _ => Ok(false),
    }
}

/// Runs the `xforge` CLI using `std::env::args()`.
pub fn run() -> ExitCode {
    if let Some(role) = proxy::detect_role() {
        return proxy::run_proxy(role);
    }

    let mut args = env::args().skip(1);
    let Some(subcmd) = args.next() else {
        print_usage();
        return ExitCode::SUCCESS;
    };

    match subcmd.as_str() {
        "-h" | "--help" => {
            print_usage();
            ExitCode::SUCCESS
        }
        "-V" | "--version" => {
            println!("xforge {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        "build" => run_build_subcmd(args),
        "cmake" => run_cmake_subcmd(args),
        "go" => run_go_subcmd(args),
        "run" => run_exec_subcmd(args),
        "env" => run_env_subcmd(args),
        "c-lib" => run_c_lib_subcmd(args),
        other => {
            eprintln!("[xforge] unknown subcommand: `{other}`");
            print_usage();
            ExitCode::FAILURE
        }
    }
}

#[cfg(feature = "rust")]
fn run_build_subcmd(mut args: impl Iterator<Item = String>) -> ExitCode {
    use xforge_rs::{BuildRequest, run_build, watch_loop};

    let mut project_dir = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut targets = Vec::new();
    let mut release = false;
    let mut no_script = false;
    let mut watch_mode = false;
    let mut toolchain_opts = ToolchainOptions::default();
    let mut extra_cargo_args = Vec::new();

    while let Some(arg) = args.next() {
        match try_parse_toolchain_flag(&arg, &mut args, &mut toolchain_opts) {
            Ok(true) => continue,
            Err(e) => {
                eprintln!("[xforge] {e}");
                return ExitCode::FAILURE;
            }
            Ok(false) => {}
        }
        match arg.as_str() {
            "-h" | "--help" => {
                print_usage();
                return ExitCode::SUCCESS;
            }
            "--release" => release = true,
            "--no-script" => no_script = true,
            "-w" | "--watch" => watch_mode = true,
            "-t" | "--target" => {
                let Some(val) = args.next() else {
                    eprintln!("[xforge] missing value for {arg}");
                    return ExitCode::FAILURE;
                };
                targets.push(TargetSpec::parse(&val));
            }
            "-C" | "--dir" => {
                let Some(val) = args.next() else {
                    eprintln!("[xforge] missing value for {arg}");
                    return ExitCode::FAILURE;
                };
                project_dir = PathBuf::from(val);
            }
            "--" => {
                extra_cargo_args.extend(args);
                break;
            }
            other => {
                extra_cargo_args.push(other.to_string());
            }
        }
    }

    let req = BuildRequest {
        project_dir,
        targets,
        release,
        no_script,
        toolchain_opts,
        extra_cargo_args,
    };

    let result = if watch_mode {
        let dir = req.project_dir.clone();
        watch_loop(&dir, || run_build(&req))
    } else {
        run_build(&req)
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("[xforge] error: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(feature = "rust"))]
fn run_build_subcmd(_args: impl Iterator<Item = String>) -> ExitCode {
    eprintln!("[xforge] error: Rust backend is not enabled (rebuild with `--features rust`)");
    ExitCode::FAILURE
}

#[cfg(feature = "cpp")]
fn run_cmake_subcmd(mut args: impl Iterator<Item = String>) -> ExitCode {
    use xforge_cpp::{CMakeRequest, run_cmake_build};

    let mut project_dir = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut build_root: Option<PathBuf> = None;
    let mut targets = Vec::new();
    let mut release = false;
    let mut generator = None;
    let mut toolchain_opts = ToolchainOptions::default();
    let mut extra_cmake_args = Vec::new();

    while let Some(arg) = args.next() {
        match try_parse_toolchain_flag(&arg, &mut args, &mut toolchain_opts) {
            Ok(true) => continue,
            Err(e) => {
                eprintln!("[xforge:cmake] {e}");
                return ExitCode::FAILURE;
            }
            Ok(false) => {}
        }
        match arg.as_str() {
            "-h" | "--help" => {
                print_usage();
                return ExitCode::SUCCESS;
            }
            "--release" => release = true,
            "-t" | "--target" => {
                let Some(val) = args.next() else {
                    eprintln!("[xforge:cmake] missing value for {arg}");
                    return ExitCode::FAILURE;
                };
                targets.push(TargetSpec::parse(&val));
            }
            "-C" | "--dir" => {
                let Some(val) = args.next() else {
                    eprintln!("[xforge:cmake] missing value for {arg}");
                    return ExitCode::FAILURE;
                };
                project_dir = PathBuf::from(val);
            }
            "-B" | "--build-dir" => {
                let Some(val) = args.next() else {
                    eprintln!("[xforge:cmake] missing value for {arg}");
                    return ExitCode::FAILURE;
                };
                build_root = Some(PathBuf::from(val));
            }
            "-G" | "--generator" => {
                let Some(val) = args.next() else {
                    eprintln!("[xforge:cmake] missing value for {arg}");
                    return ExitCode::FAILURE;
                };
                generator = Some(val);
            }
            "--" => {
                extra_cmake_args.extend(args);
                break;
            }
            other => extra_cmake_args.push(other.to_string()),
        }
    }

    let build_root = build_root.unwrap_or_else(|| project_dir.join("build").join("xforge"));
    let req = CMakeRequest {
        project_dir,
        build_root,
        targets,
        release,
        generator,
        toolchain_opts,
        extra_cmake_args,
    };

    match run_cmake_build(&req) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("[xforge:cmake] error: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(feature = "cpp"))]
fn run_cmake_subcmd(_args: impl Iterator<Item = String>) -> ExitCode {
    eprintln!("[xforge] error: C/C++ backend is not enabled (rebuild with `--features cpp`)");
    ExitCode::FAILURE
}

#[cfg(feature = "go")]
fn run_go_subcmd(mut args: impl Iterator<Item = String>) -> ExitCode {
    use xforge_go::{GoBuildRequest, run_go_build};

    let mut project_dir = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut targets = Vec::new();
    let mut output = None;
    let mut toolchain_opts = ToolchainOptions::default();
    let mut extra_go_args = Vec::new();

    while let Some(arg) = args.next() {
        match try_parse_toolchain_flag(&arg, &mut args, &mut toolchain_opts) {
            Ok(true) => continue,
            Err(e) => {
                eprintln!("[xforge:go] {e}");
                return ExitCode::FAILURE;
            }
            Ok(false) => {}
        }
        match arg.as_str() {
            "-h" | "--help" => {
                print_usage();
                return ExitCode::SUCCESS;
            }
            "-t" | "--target" => {
                let Some(val) = args.next() else {
                    eprintln!("[xforge:go] missing value for {arg}");
                    return ExitCode::FAILURE;
                };
                targets.push(TargetSpec::parse(&val));
            }
            "-C" | "--dir" => {
                let Some(val) = args.next() else {
                    eprintln!("[xforge:go] missing value for {arg}");
                    return ExitCode::FAILURE;
                };
                project_dir = PathBuf::from(val);
            }
            "-o" | "--output" => {
                let Some(val) = args.next() else {
                    eprintln!("[xforge:go] missing value for {arg}");
                    return ExitCode::FAILURE;
                };
                output = Some(PathBuf::from(val));
            }
            "--" => {
                extra_go_args.extend(args);
                break;
            }
            other => extra_go_args.push(other.to_string()),
        }
    }

    let req = GoBuildRequest {
        project_dir,
        targets,
        output,
        toolchain_opts,
        extra_go_args,
    };

    match run_go_build(&req) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("[xforge:go] error: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(feature = "go"))]
fn run_go_subcmd(_args: impl Iterator<Item = String>) -> ExitCode {
    eprintln!("[xforge] error: Go backend is not enabled (rebuild with `--features go`)");
    ExitCode::FAILURE
}

fn run_exec_subcmd(mut args: impl Iterator<Item = String>) -> ExitCode {
    let mut project_dir = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut target_raw: Option<String> = None;
    let mut toolchain_opts = ToolchainOptions::default();
    let mut cmd_and_args = Vec::new();

    while let Some(arg) = args.next() {
        match try_parse_toolchain_flag(&arg, &mut args, &mut toolchain_opts) {
            Ok(true) => continue,
            Err(e) => {
                eprintln!("[xforge:run] {e}");
                return ExitCode::FAILURE;
            }
            Ok(false) => {}
        }
        match arg.as_str() {
            "-h" | "--help" => {
                print_usage();
                return ExitCode::SUCCESS;
            }
            "-t" | "--target" => target_raw = args.next(),
            "-C" | "--dir" => {
                if let Some(val) = args.next() {
                    project_dir = PathBuf::from(val);
                }
            }
            "--" => {
                cmd_and_args.extend(args);
                break;
            }
            other => {
                cmd_and_args.push(other.to_string());
                cmd_and_args.extend(args);
                break;
            }
        }
    }

    let Some(target_str) = target_raw else {
        eprintln!("[xforge:run] missing `-t <TRIPLE>`");
        return ExitCode::FAILURE;
    };
    let Some((prog, prog_args)) = cmd_and_args.split_first() else {
        eprintln!("[xforge:run] missing command after `--`");
        return ExitCode::FAILURE;
    };

    let target = TargetSpec::parse(&target_str);
    let tc = match prepare_toolchain(&target, &toolchain_opts) {
        Ok(tc) => tc,
        Err(e) => {
            eprintln!("[xforge:run] error: {e}");
            return ExitCode::FAILURE;
        }
    };
    eprintln!("[xforge:run] toolchain: {}", tc.summary);

    let mut cmd = Command::new(prog);
    cmd.current_dir(&project_dir).args(prog_args);
    for (k, v) in tc.generic_vars(&target) {
        cmd.env(k, v);
    }

    match cmd.status() {
        Ok(status) if status.success() => ExitCode::SUCCESS,
        Ok(status) => ExitCode::from(status.code().unwrap_or(1) as u8),
        Err(e) => {
            eprintln!("[xforge:run] failed to launch `{prog}`: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run_env_subcmd(mut args: impl Iterator<Item = String>) -> ExitCode {
    let mut target_raw: Option<String> = None;
    let mut format = "sh".to_string();
    let mut cmake_out: Option<PathBuf> = None;
    let mut meson_out: Option<PathBuf> = None;
    let mut toolchain_opts = ToolchainOptions::default();

    while let Some(arg) = args.next() {
        match try_parse_toolchain_flag(&arg, &mut args, &mut toolchain_opts) {
            Ok(true) => continue,
            Err(e) => {
                eprintln!("[xforge:env] {e}");
                return ExitCode::FAILURE;
            }
            Ok(false) => {}
        }
        match arg.as_str() {
            "-h" | "--help" => {
                print_usage();
                return ExitCode::SUCCESS;
            }
            "-t" | "--target" => target_raw = args.next(),
            "--format" => {
                if let Some(val) = args.next() {
                    format = val;
                }
            }
            "--cmake-toolchain" => {
                if let Some(val) = args.next() {
                    cmake_out = Some(PathBuf::from(val));
                }
            }
            "--meson-cross-file" => {
                if let Some(val) = args.next() {
                    meson_out = Some(PathBuf::from(val));
                }
            }
            other => {
                eprintln!("[xforge:env] unknown arg: `{other}`");
                return ExitCode::FAILURE;
            }
        }
    }

    let Some(target_str) = target_raw else {
        eprintln!("[xforge:env] missing `-t <TRIPLE>`");
        return ExitCode::FAILURE;
    };

    let target = TargetSpec::parse(&target_str);
    let tc = match prepare_toolchain(&target, &toolchain_opts) {
        Ok(tc) => tc,
        Err(e) => {
            eprintln!("[xforge:env] error: {e}");
            return ExitCode::FAILURE;
        }
    };

    if let Some(path) = &cmake_out {
        if let Err(e) = write_cmake_toolchain_file(&target, &tc, path) {
            eprintln!("[xforge:env] error: {e}");
            return ExitCode::FAILURE;
        }
        eprintln!("[xforge:env] wrote CMake toolchain: {}", path.display());
    }
    if let Some(path) = &meson_out {
        if let Err(e) = write_meson_cross_file(&target, &tc, path) {
            eprintln!("[xforge:env] error: {e}");
            return ExitCode::FAILURE;
        }
        eprintln!("[xforge:env] wrote Meson cross-file: {}", path.display());
    }

    for (k, v) in tc.generic_vars(&target) {
        match format.as_str() {
            "powershell" | "pwsh" => println!("$env:{k} = '{}'", v.replace('\'', "''")),
            "github-env" => println!("{k}={v}"),
            _ => println!("export {k}='{}'", v.replace('\'', "'\\''")),
        }
    }
    ExitCode::SUCCESS
}

#[cfg(feature = "cpp")]
fn run_c_lib_subcmd(mut args: impl Iterator<Item = String>) -> ExitCode {
    use xforge_cpp::{CLibRequest, build_c_library};

    let mut name = String::new();
    let mut project_dir = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut out_dir = PathBuf::from("target/xforge-cache/gen/clib");
    let mut target_raw: Option<String> = None;
    let mut cpp = false;
    let mut sources = Vec::new();
    let mut include_dirs = Vec::new();
    let mut defines = Vec::new();
    let mut flags = Vec::new();
    let mut toolchain_opts = ToolchainOptions::default();

    while let Some(arg) = args.next() {
        match try_parse_toolchain_flag(&arg, &mut args, &mut toolchain_opts) {
            Ok(true) => continue,
            Err(e) => {
                eprintln!("[xforge:c-lib] {e}");
                return ExitCode::FAILURE;
            }
            Ok(false) => {}
        }
        match arg.as_str() {
            "--name" => name = args.next().unwrap_or_default(),
            "-C" | "--dir" => {
                if let Some(v) = args.next() {
                    project_dir = PathBuf::from(v);
                }
            }
            "--out-dir" => {
                if let Some(v) = args.next() {
                    out_dir = PathBuf::from(v);
                }
            }
            "-t" | "--target" => target_raw = args.next(),
            "--cpp" => cpp = true,
            "--src" => {
                if let Some(v) = args.next() {
                    sources.push(PathBuf::from(v));
                }
            }
            "-I" => {
                if let Some(v) = args.next() {
                    include_dirs.push(PathBuf::from(v));
                }
            }
            "-D" => {
                if let Some(v) = args.next() {
                    defines.push(v);
                }
            }
            "--flag" => {
                if let Some(v) = args.next() {
                    flags.push(v);
                }
            }
            other => {
                eprintln!("[xforge:c-lib] unknown arg: `{other}`");
                return ExitCode::FAILURE;
            }
        }
    }

    if name.is_empty() {
        eprintln!("[xforge:c-lib] missing --name");
        return ExitCode::FAILURE;
    }

    let target_str = target_raw.unwrap_or_else(|| {
        if cfg!(target_os = "macos") {
            "aarch64-apple-darwin".to_string()
        } else {
            "x86_64-unknown-linux-gnu".to_string()
        }
    });

    let req = CLibRequest {
        name,
        project_dir,
        out_dir,
        target: TargetSpec::parse(&target_str),
        cpp,
        sources,
        include_dirs,
        defines,
        flags,
        toolchain_opts,
        emit_compile_commands: true,
    };

    match build_c_library(&req) {
        Ok(out) => {
            eprintln!(
                "[xforge:c-lib] archive: {} ({} compiled, {} cached)",
                out.archive_path.display(),
                out.compiled_count,
                out.cached_count
            );
            if let Some(compdb) = out.compile_commands_path {
                eprintln!("[xforge:c-lib] compile_commands.json: {}", compdb.display());
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("[xforge:c-lib] error: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(feature = "cpp"))]
fn run_c_lib_subcmd(_args: impl Iterator<Item = String>) -> ExitCode {
    eprintln!("[xforge] error: C/C++ backend is not enabled (rebuild with `--features cpp`)");
    ExitCode::FAILURE
}
