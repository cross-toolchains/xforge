//! `rsforge` CLI entry point.
//!
//! Operates in two modes:
//! - **Multicall proxy mode**: when invoked via a symlink/copy such as `rsforge-cc` or
//!   `rsforge-clang-cl`, immediately forwards the compilation/linking invocation to the
//!   configured cross-toolchain backend.
//! - **Build orchestrator mode**: parses CLI flags and dispatches to either a project's
//!   two-phase `forge.rs` build runner or directly to `CargoStep`.

mod cas;
mod dag;
mod depfile;
mod proxy;
mod runner;
mod target;
mod toolchain;
mod watch;

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use runner::{BuildRequest, run_build};
use target::TargetSpec;
use toolchain::ToolchainOptions;

fn print_usage() {
    eprintln!(
        "rsforge {}\n\n\
         Usage:\n  \
           rsforge build [OPTIONS] [-- <CARGO_ARGS>...]\n\n\
         Options:\n  \
           -t, --target <TRIPLE>     Target triple (repeatable; supports glibc suffix e.g. x86_64-unknown-linux-gnu.2.17)\n  \
           -C, --dir <PATH>          Project directory (default: current directory)\n  \
           --apple-sdk <PATH>        Custom macOS/iOS SDK path (or RSFORGE_APPLE_SDK)\n  \
           --msvc-sdk <PATH>         xwin-style MSVC CRT + Windows SDK path (or RSFORGE_MSVC_SDK)\n  \
           --accept-ms-license       Accept Microsoft license to auto-fetch MSVC SDK via xwin\n  \
           --android-ndk <PATH>      Android NDK root path (or ANDROID_NDK_HOME)\n  \
           --sysroot <PATH>          Generic sysroot override (or RSFORGE_SYSROOT)\n  \
           --no-script               Bypass forge.rs and run CargoStep directly\n  \
           -w, --watch               Watch project files and rebuild incrementally on changes\n  \
           --release                 Build artifacts in release mode\n  \
           -h, --help                Show this help",
        env!("CARGO_PKG_VERSION")
    );
}

fn main() -> ExitCode {
    if let Some(role) = proxy::detect_role() {
        return proxy::run_proxy(role);
    }

    let mut args = env::args().skip(1);
    let Some(subcmd) = args.next() else {
        print_usage();
        return ExitCode::SUCCESS;
    };

    if subcmd == "-h" || subcmd == "--help" {
        print_usage();
        return ExitCode::SUCCESS;
    }

    if subcmd == "-V" || subcmd == "--version" {
        println!("rsforge {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }

    if subcmd != "build" {
        eprintln!("[rsforge] unknown subcommand: `{subcmd}`");
        print_usage();
        return ExitCode::FAILURE;
    }

    let mut project_dir = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut targets = Vec::new();
    let mut release = false;
    let mut no_script = false;
    let mut watch_mode = false;
    let mut apple_sdk = None;
    let mut msvc_sdk = None;
    let mut accept_ms_license = false;
    let mut android_ndk = None;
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
            "--accept-ms-license" => accept_ms_license = true,
            "-t" | "--target" => {
                let Some(val) = args.next() else {
                    eprintln!("[rsforge] missing value for {arg}");
                    return ExitCode::FAILURE;
                };
                targets.push(TargetSpec::parse(&val));
            }
            "-C" | "--dir" => {
                let Some(val) = args.next() else {
                    eprintln!("[rsforge] missing value for {arg}");
                    return ExitCode::FAILURE;
                };
                project_dir = PathBuf::from(val);
            }
            "--apple-sdk" => {
                let Some(val) = args.next() else {
                    eprintln!("[rsforge] missing value for {arg}");
                    return ExitCode::FAILURE;
                };
                apple_sdk = Some(PathBuf::from(val));
            }
            "--msvc-sdk" => {
                let Some(val) = args.next() else {
                    eprintln!("[rsforge] missing value for {arg}");
                    return ExitCode::FAILURE;
                };
                msvc_sdk = Some(PathBuf::from(val));
            }
            "--android-ndk" => {
                let Some(val) = args.next() else {
                    eprintln!("[rsforge] missing value for {arg}");
                    return ExitCode::FAILURE;
                };
                android_ndk = Some(PathBuf::from(val));
            }
            "--sysroot" => {
                let Some(val) = args.next() else {
                    eprintln!("[rsforge] missing value for {arg}");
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
        },
        extra_cargo_args,
    };

    let result = if watch_mode {
        let dir = req.project_dir.clone();
        watch::watch_loop(&dir, || run_build(&req))
    } else {
        run_build(&req)
    };

    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("[rsforge] error: {err}");
            ExitCode::FAILURE
        }
    }
}
