//! `xforge` CLI dispatcher.
//!
//! Operates in two modes:
//! - **Multicall proxy mode**: when invoked via a symlink/copy such as `xforge-clang` or
//!   `xforge-clang-cl`, immediately forwards the compilation/linking invocation to the
//!   configured cross-toolchain backend.
//! - **Build orchestrator mode**: parses CLI flags and dispatches to the enabled language
//!   backends (`rust`, `cpp`, `go`).

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use xforge_cc::{TargetSpec, ToolchainOptions, proxy};

fn print_usage() {
    eprintln!(
        "xforge {}\n\n\
         Usage:\n  \
           xforge build [OPTIONS] [-- <CARGO_ARGS>...]\n  \
           xforge c-lib [OPTIONS]\n\n\
         Options:\n  \
           -t, --target <TRIPLE>     Target triple (repeatable; supports glibc suffix e.g. x86_64-unknown-linux-gnu.2.17)\n  \
           -C, --dir <PATH>          Project directory (default: current directory)\n  \
           --apple-sdk <PATH>        Custom macOS/iOS SDK path (or XFORGE_APPLE_SDK)\n  \
           --accept-apple-license    Accept Apple license to auto-fetch macOS SDK via xmac\n  \
           --msvc-sdk <PATH>         xwin-style MSVC CRT + Windows SDK path (or XFORGE_MSVC_SDK)\n  \
           --accept-ms-license       Accept Microsoft license to auto-fetch MSVC SDK via xwin\n  \
           --android-ndk <PATH>      Android NDK root path (or ANDROID_NDK_HOME)\n  \
           --accept-android-license  Accept Android SDK license to auto-fetch sysroot via xdroid\n  \
           --sysroot <PATH>          Generic sysroot override (or XFORGE_SYSROOT)\n  \
           --no-script               Bypass forge.rs and run CargoStep directly\n  \
           -w, --watch               Watch project files and rebuild incrementally on changes\n  \
           --release                 Build artifacts in release mode\n  \
           -h, --help                Show this help",
        env!("CARGO_PKG_VERSION")
    );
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
        "c-lib" => run_c_lib_subcmd(args),
        "build" => run_build_subcmd(args),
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
    let mut apple_sdk = None;
    let mut accept_apple_license = false;
    let mut msvc_sdk = None;
    let mut accept_ms_license = false;
    let mut android_ndk = None;
    let mut accept_android_license = false;
    let mut sysroot = None;
    let mut extra_cargo_args = Vec::new();

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                print_usage();
                return ExitCode::SUCCESS;
            }
            "--release" => release = true,
            "--no-script" => no_script = true,
            "-w" | "--watch" => watch_mode = true,
            "--accept-apple-license" => accept_apple_license = true,
            "--accept-ms-license" => accept_ms_license = true,
            "--accept-android-license" => accept_android_license = true,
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
            "--apple-sdk" => {
                let Some(val) = args.next() else {
                    eprintln!("[xforge] missing value for {arg}");
                    return ExitCode::FAILURE;
                };
                apple_sdk = Some(PathBuf::from(val));
            }
            "--msvc-sdk" => {
                let Some(val) = args.next() else {
                    eprintln!("[xforge] missing value for {arg}");
                    return ExitCode::FAILURE;
                };
                msvc_sdk = Some(PathBuf::from(val));
            }
            "--android-ndk" => {
                let Some(val) = args.next() else {
                    eprintln!("[xforge] missing value for {arg}");
                    return ExitCode::FAILURE;
                };
                android_ndk = Some(PathBuf::from(val));
            }
            "--sysroot" => {
                let Some(val) = args.next() else {
                    eprintln!("[xforge] missing value for {arg}");
                    return ExitCode::FAILURE;
                };
                sysroot = Some(PathBuf::from(val));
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
        toolchain_opts: ToolchainOptions {
            apple_sdk,
            msvc_sdk,
            android_ndk,
            sysroot,
            accept_ms_license,
            accept_apple_license,
            accept_android_license,
        },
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

    while let Some(arg) = args.next() {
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
        toolchain_opts: ToolchainOptions::default(),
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
