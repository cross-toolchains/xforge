//! `xforge` CLI dispatcher powered by [`clap`].
//!
//! Dispatches to `build` (Cargo/Rust), `cmake` (CMake C/C++), `go` (Go + CGO),
//! `run` (any command with injected toolchain env), `env` (export shell / GitHub
//! Actions env / CMake toolchain / Meson cross-file), and `c-lib`.

use std::env;
use std::path::PathBuf;
use std::process::{Command, ExitCode};

use clap::{Args, Parser, Subcommand};

use xforge_cc::{
    BuildArtifact, PostProcessOptions, TargetSpec, ToolchainOptions, prepare_toolchain,
    render_artifact_manifest_json, write_artifact_manifest, write_cmake_toolchain_file,
    write_meson_cross_file, xcompiler::CompilerBackend,
};

#[derive(Debug, Parser)]
#[command(
    name = "xforge",
    version,
    about = "Deterministic cross-compilation build orchestrator powered by xcompiler and xsysroot."
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Cross-compile a Rust/Cargo project (or execute a project's `forge.rs` DAG runner).
    Build(BuildArgs),
    /// Cross-compile a CMake C/C++ project via an auto-generated toolchain file.
    Cmake(CmakeArgs),
    /// Cross-compile a Go/CGO project with injected cross-toolchain env.
    Go(GoArgs),
    /// Run any command with cross-toolchain environment variables injected.
    Run(RunArgs),
    /// Print shell / GitHub Actions environment variables or emit CMake/Meson cross-files.
    Env(EnvArgs),
    /// Compile and archive a CAS-cached C/C++ static library.
    #[command(name = "c-lib")]
    CLib(CLibArgs),
}

#[derive(Debug, Clone, Args)]
pub struct ToolchainArgs {
    /// Preferred compiler backend (`llvm` or `gcc`).
    #[arg(long, default_value = "llvm", env = "XFORGE_BACKEND")]
    pub backend: String,
    /// Allow fallback to the alternate compiler backend (default: strict).
    #[arg(long)]
    pub fallback: bool,
    /// Override managed LLVM version.
    #[arg(long, env = "XFORGE_LLVM_VERSION")]
    pub llvm_version: Option<String>,
    /// Custom macOS/iOS SDK or Xcode path.
    #[arg(long)]
    pub apple_sdk: Option<PathBuf>,
    /// Accept Apple license to auto-fetch macOS SDK via xmac.
    #[arg(long, env = "XMAC_ACCEPT_LICENSE")]
    pub accept_apple_license: bool,
    /// Windows MSVC sysroot override.
    #[arg(long)]
    pub msvc_sdk: Option<PathBuf>,
    /// Accept Microsoft license to auto-fetch MSVC SDK via xwindows.
    #[arg(long, env = "XWINDOWS_ACCEPT_LICENSE")]
    pub accept_ms_license: bool,
    /// Android NDK root path.
    #[arg(long)]
    pub android_ndk: Option<PathBuf>,
    /// Accept Android SDK license to auto-fetch sysroot via xdroid.
    #[arg(long, env = "XDROID_ACCEPT_LICENSE")]
    pub accept_android_license: bool,
    /// OpenHarmony SDK archive path for xohos.
    #[arg(long)]
    pub ohos_sdk: Option<PathBuf>,
    /// Generic sysroot override.
    #[arg(long)]
    pub sysroot: Option<PathBuf>,
}

impl ToolchainArgs {
    pub fn to_toolchain_options(&self) -> Result<ToolchainOptions, String> {
        Ok(ToolchainOptions {
            backend: CompilerBackend::parse(&self.backend)?,
            fallback: self.fallback,
            llvm_version: self.llvm_version.clone(),
            apple_sdk: self.apple_sdk.clone(),
            msvc_sdk: self.msvc_sdk.clone(),
            android_ndk: self.android_ndk.clone(),
            ohos_sdk: self.ohos_sdk.clone(),
            sysroot: self.sysroot.clone(),
            accept_ms_license: self.accept_ms_license,
            accept_apple_license: self.accept_apple_license,
            accept_android_license: self.accept_android_license,
        })
    }
}

#[derive(Debug, Clone, Args)]
pub struct OutputArgs {
    /// Strip symbols from executables/dynamic libs via llvm-strip.
    #[arg(long)]
    pub strip: bool,
    /// Extract/attach detached debug symbols (.debug/.pdb/.dSYM).
    #[arg(long)]
    pub split_debug: bool,
    /// Write standardized JSON BuildArtifact manifest to PATH.
    #[arg(long)]
    pub artifact_manifest: Option<PathBuf>,
    /// Print standardized JSON BuildArtifact manifest to stdout.
    #[arg(long)]
    pub json: bool,
}

impl OutputArgs {
    fn postprocess(&self) -> PostProcessOptions {
        PostProcessOptions {
            strip: self.strip,
            split_debug: self.split_debug,
        }
    }
}

#[derive(Debug, Clone, Args)]
pub struct BuildArgs {
    /// Target triple (repeatable; supports qualifiers e.g. x86_64-unknown-linux-gnu.2.31).
    #[arg(short = 't', long = "target")]
    pub targets: Vec<String>,
    /// Project directory (default: current directory).
    #[arg(short = 'C', long = "dir")]
    pub dir: Option<PathBuf>,
    /// Build artifacts in release mode.
    #[arg(long)]
    pub release: bool,
    /// Bypass `<project>/forge.rs` and invoke Cargo directly.
    #[arg(long)]
    pub no_script: bool,
    /// Watch source files and rebuild on changes.
    #[arg(short = 'w', long = "watch")]
    pub watch: bool,
    #[command(flatten)]
    pub toolchain: ToolchainArgs,
    #[command(flatten)]
    pub output: OutputArgs,
    /// Extra arguments forwarded to `cargo build` (after `--`).
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    pub extra_cargo_args: Vec<String>,
}

#[derive(Debug, Clone, Args)]
pub struct CmakeArgs {
    /// Target triple (repeatable).
    #[arg(short = 't', long = "target")]
    pub targets: Vec<String>,
    /// Project directory (default: current directory).
    #[arg(short = 'C', long = "dir")]
    pub dir: Option<PathBuf>,
    /// Build output root directory.
    #[arg(short = 'B', long = "build-dir")]
    pub build_dir: Option<PathBuf>,
    /// CMake generator name (e.g. Ninja).
    #[arg(short = 'G', long = "generator")]
    pub generator: Option<String>,
    /// Build artifacts in Release mode.
    #[arg(long)]
    pub release: bool,
    #[command(flatten)]
    pub toolchain: ToolchainArgs,
    #[command(flatten)]
    pub output: OutputArgs,
    /// Extra arguments forwarded to `cmake` configure (after `--`).
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    pub extra_cmake_args: Vec<String>,
}

#[derive(Debug, Clone, Args)]
pub struct GoArgs {
    /// Target triple (repeatable).
    #[arg(short = 't', long = "target")]
    pub targets: Vec<String>,
    /// Project directory (default: current directory).
    #[arg(short = 'C', long = "dir")]
    pub dir: Option<PathBuf>,
    /// Output binary/library path (`-o`).
    #[arg(short = 'o', long = "output")]
    pub out_path: Option<PathBuf>,
    #[command(flatten)]
    pub toolchain: ToolchainArgs,
    #[command(flatten)]
    pub output: OutputArgs,
    /// Extra arguments forwarded to `go build` (after `--`).
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    pub extra_go_args: Vec<String>,
}

#[derive(Debug, Clone, Args)]
pub struct RunArgs {
    /// Target triple (repeatable; runs command once per target).
    #[arg(short = 't', long = "target", required = true)]
    pub targets: Vec<String>,
    /// Working directory (default: current directory).
    #[arg(short = 'C', long = "dir")]
    pub dir: Option<PathBuf>,
    #[command(flatten)]
    pub toolchain: ToolchainArgs,
    /// Command and arguments to execute (supports `{target}` and `{exe_suffix}` placeholders).
    #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
    pub command: Vec<String>,
}

#[derive(Debug, Clone, Args)]
pub struct EnvArgs {
    /// Target triple.
    #[arg(short = 't', long = "target")]
    pub target: String,
    /// Output format (`sh`, `powershell`, `github-env`).
    #[arg(long, default_value = "sh")]
    pub format: String,
    /// Write a CMake toolchain file to PATH.
    #[arg(long)]
    pub cmake_toolchain: Option<PathBuf>,
    /// Write a Meson cross-file to PATH.
    #[arg(long)]
    pub meson_cross_file: Option<PathBuf>,
    #[command(flatten)]
    pub toolchain: ToolchainArgs,
}

#[derive(Debug, Clone, Args)]
pub struct CLibArgs {
    /// Static library name.
    #[arg(long)]
    pub name: String,
    /// Project directory (default: current directory).
    #[arg(short = 'C', long = "dir")]
    pub dir: Option<PathBuf>,
    /// Output directory for objects, archive, and `compile_commands.json`.
    #[arg(long, default_value = "target/xforge-cache/gen/clib")]
    pub out_dir: PathBuf,
    /// Target triple.
    #[arg(short = 't', long = "target")]
    pub target: Option<String>,
    /// Compile as C++ instead of C.
    #[arg(long)]
    pub cpp: bool,
    /// Source file path (repeatable).
    #[arg(long = "src")]
    pub sources: Vec<PathBuf>,
    /// Include directory (repeatable).
    #[arg(short = 'I')]
    pub include_dirs: Vec<PathBuf>,
    /// Preprocessor macro definition (repeatable).
    #[arg(short = 'D')]
    pub defines: Vec<String>,
    /// Extra compiler flag (repeatable).
    #[arg(long = "flag")]
    pub flags: Vec<String>,
    #[command(flatten)]
    pub toolchain: ToolchainArgs,
}

fn emit_artifact_outputs(artifacts: &[BuildArtifact], out: &OutputArgs) -> Result<(), String> {
    if let Some(path) = &out.artifact_manifest {
        write_artifact_manifest(path, artifacts)?;
        eprintln!(
            "[xforge] wrote artifact manifest ({} item(s)): {}",
            artifacts.len(),
            path.display()
        );
    }
    if out.json {
        let json = render_artifact_manifest_json(artifacts)?;
        println!("{json}");
    }
    Ok(())
}

/// Expands simple `xforge run` placeholders (`{target}`, `{exe_suffix}`).
pub fn expand_run_placeholders(template: &str, target: &TargetSpec) -> String {
    template
        .replace("{target}", &target.cargo_triple)
        .replace("{exe_suffix}", target.exe_suffix())
}

fn resolve_project_dir(dir: Option<PathBuf>) -> PathBuf {
    dir.unwrap_or_else(|| env::current_dir().unwrap_or_else(|_| PathBuf::from(".")))
}

/// Runs the `xforge` CLI using `std::env::args()`.
pub fn run() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Commands::Build(args) => run_build_subcmd(args),
        Commands::Cmake(args) => run_cmake_subcmd(args),
        Commands::Go(args) => run_go_subcmd(args),
        Commands::Run(args) => run_exec_subcmd(args),
        Commands::Env(args) => run_env_subcmd(args),
        Commands::CLib(args) => run_c_lib_subcmd(args),
    }
}

#[cfg(feature = "rust")]
fn run_build_subcmd(args: BuildArgs) -> ExitCode {
    use xforge_rs::{BuildRequest, run_build, watch_loop};

    let toolchain_opts = match args.toolchain.to_toolchain_options() {
        Ok(opts) => opts,
        Err(e) => {
            eprintln!("[xforge] {e}");
            return ExitCode::FAILURE;
        }
    };

    let req = BuildRequest {
        project_dir: resolve_project_dir(args.dir),
        targets: args.targets.iter().map(|t| TargetSpec::parse(t)).collect(),
        release: args.release,
        no_script: args.no_script,
        toolchain_opts,
        postprocess: args.output.postprocess(),
        extra_cargo_args: args.extra_cargo_args,
    };

    let result = if args.watch {
        let dir = req.project_dir.clone();
        watch_loop(&dir, || {
            let artifacts = run_build(&req)?;
            emit_artifact_outputs(&artifacts, &args.output)
        })
    } else {
        run_build(&req).and_then(|artifacts| emit_artifact_outputs(&artifacts, &args.output))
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
fn run_build_subcmd(_args: BuildArgs) -> ExitCode {
    eprintln!("[xforge] error: Rust backend is not enabled (rebuild with `--features rust`)");
    ExitCode::FAILURE
}

#[cfg(feature = "cpp")]
fn run_cmake_subcmd(args: CmakeArgs) -> ExitCode {
    use xforge_cpp::{CMakeRequest, run_cmake_build};

    let toolchain_opts = match args.toolchain.to_toolchain_options() {
        Ok(opts) => opts,
        Err(e) => {
            eprintln!("[xforge:cmake] {e}");
            return ExitCode::FAILURE;
        }
    };

    let project_dir = resolve_project_dir(args.dir);
    let build_root = args
        .build_dir
        .unwrap_or_else(|| project_dir.join("build").join("xforge"));
    let req = CMakeRequest {
        project_dir,
        build_root,
        targets: args.targets.iter().map(|t| TargetSpec::parse(t)).collect(),
        release: args.release,
        generator: args.generator,
        toolchain_opts,
        postprocess: args.output.postprocess(),
        extra_cmake_args: args.extra_cmake_args,
    };

    match run_cmake_build(&req)
        .and_then(|artifacts| emit_artifact_outputs(&artifacts, &args.output))
    {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("[xforge:cmake] error: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(feature = "cpp"))]
fn run_cmake_subcmd(_args: CmakeArgs) -> ExitCode {
    eprintln!("[xforge] error: C/C++ backend is not enabled (rebuild with `--features cpp`)");
    ExitCode::FAILURE
}

#[cfg(feature = "go")]
fn run_go_subcmd(args: GoArgs) -> ExitCode {
    use xforge_go::{GoBuildRequest, run_go_build};

    let toolchain_opts = match args.toolchain.to_toolchain_options() {
        Ok(opts) => opts,
        Err(e) => {
            eprintln!("[xforge:go] {e}");
            return ExitCode::FAILURE;
        }
    };

    let req = GoBuildRequest {
        project_dir: resolve_project_dir(args.dir),
        targets: args.targets.iter().map(|t| TargetSpec::parse(t)).collect(),
        output: args.out_path,
        toolchain_opts,
        postprocess: args.output.postprocess(),
        extra_go_args: args.extra_go_args,
    };

    match run_go_build(&req).and_then(|artifacts| emit_artifact_outputs(&artifacts, &args.output)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("[xforge:go] error: {err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(feature = "go"))]
fn run_go_subcmd(_args: GoArgs) -> ExitCode {
    eprintln!("[xforge] error: Go backend is not enabled (rebuild with `--features go`)");
    ExitCode::FAILURE
}

fn run_exec_subcmd(args: RunArgs) -> ExitCode {
    let toolchain_opts = match args.toolchain.to_toolchain_options() {
        Ok(opts) => opts,
        Err(e) => {
            eprintln!("[xforge:run] {e}");
            return ExitCode::FAILURE;
        }
    };

    let Some((prog_tpl, prog_arg_tpls)) = args.command.split_first() else {
        eprintln!("[xforge:run] missing command after `--`");
        return ExitCode::FAILURE;
    };

    let project_dir = resolve_project_dir(args.dir);
    let targets: Vec<TargetSpec> = args.targets.iter().map(|t| TargetSpec::parse(t)).collect();

    for target in &targets {
        if targets.len() > 1 {
            eprintln!("\n[xforge:run] === target: {target} ===");
        }
        let tc = match prepare_toolchain(target, &toolchain_opts) {
            Ok(tc) => tc,
            Err(e) => {
                eprintln!("[xforge:run] error: {e}");
                return ExitCode::FAILURE;
            }
        };
        eprintln!("[xforge:run] toolchain: {}", tc.summary);

        let prog = expand_run_placeholders(prog_tpl, target);
        let expanded_args: Vec<String> = prog_arg_tpls
            .iter()
            .map(|a| expand_run_placeholders(a, target))
            .collect();

        let mut cmd = Command::new(&prog);
        cmd.current_dir(&project_dir).args(&expanded_args);
        for (k, v) in tc.generic_vars(target) {
            cmd.env(k, v);
        }

        match cmd.status() {
            Ok(status) if status.success() => {}
            Ok(status) => return ExitCode::from(status.code().unwrap_or(1) as u8),
            Err(e) => {
                eprintln!("[xforge:run] failed to launch `{prog}`: {e}");
                return ExitCode::FAILURE;
            }
        }
    }

    ExitCode::SUCCESS
}

fn run_env_subcmd(args: EnvArgs) -> ExitCode {
    let toolchain_opts = match args.toolchain.to_toolchain_options() {
        Ok(opts) => opts,
        Err(e) => {
            eprintln!("[xforge:env] {e}");
            return ExitCode::FAILURE;
        }
    };

    let target = TargetSpec::parse(&args.target);
    let tc = match prepare_toolchain(&target, &toolchain_opts) {
        Ok(tc) => tc,
        Err(e) => {
            eprintln!("[xforge:env] error: {e}");
            return ExitCode::FAILURE;
        }
    };

    if let Some(path) = &args.cmake_toolchain {
        if let Err(e) = write_cmake_toolchain_file(&target, &tc, path) {
            eprintln!("[xforge:env] error: {e}");
            return ExitCode::FAILURE;
        }
        eprintln!("[xforge:env] wrote CMake toolchain: {}", path.display());
    }
    if let Some(path) = &args.meson_cross_file {
        if let Err(e) = write_meson_cross_file(&target, &tc, path) {
            eprintln!("[xforge:env] error: {e}");
            return ExitCode::FAILURE;
        }
        eprintln!("[xforge:env] wrote Meson cross-file: {}", path.display());
    }

    for (k, v) in tc.generic_vars(&target) {
        match args.format.as_str() {
            "powershell" | "pwsh" => println!("$env:{k} = '{}'", v.replace('\'', "''")),
            "github-env" => println!("{k}={v}"),
            _ => println!("export {k}='{}'", v.replace('\'', "'\\''")),
        }
    }
    ExitCode::SUCCESS
}

#[cfg(feature = "cpp")]
fn run_c_lib_subcmd(args: CLibArgs) -> ExitCode {
    use xforge_cpp::{CLibRequest, build_c_library};

    let toolchain_opts = match args.toolchain.to_toolchain_options() {
        Ok(opts) => opts,
        Err(e) => {
            eprintln!("[xforge:c-lib] {e}");
            return ExitCode::FAILURE;
        }
    };

    let target_str = args.target.unwrap_or_else(|| {
        if cfg!(target_os = "macos") {
            "aarch64-apple-darwin".to_string()
        } else {
            "x86_64-unknown-linux-gnu".to_string()
        }
    });

    let req = CLibRequest {
        name: args.name,
        project_dir: resolve_project_dir(args.dir),
        out_dir: args.out_dir,
        target: TargetSpec::parse(&target_str),
        cpp: args.cpp,
        sources: args.sources,
        include_dirs: args.include_dirs,
        defines: args.defines,
        flags: args.flags,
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
fn run_c_lib_subcmd(_args: CLibArgs) -> ExitCode {
    eprintln!("[xforge] error: C/C++ backend is not enabled (rebuild with `--features cpp`)");
    ExitCode::FAILURE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expands_run_placeholders_for_windows_unix_and_wasm() {
        let win = TargetSpec::parse("x86_64-pc-windows-msvc");
        assert_eq!(
            expand_run_placeholders("dist/app-{target}{exe_suffix}", &win),
            "dist/app-x86_64-pc-windows-msvc.exe"
        );

        let linux = TargetSpec::parse("aarch64-unknown-linux-gnu.2.31");
        assert_eq!(
            expand_run_placeholders("dist/app-{target}{exe_suffix}", &linux),
            "dist/app-aarch64-unknown-linux-gnu"
        );

        let wasm = TargetSpec::parse("wasm32-wasip1");
        assert_eq!(
            expand_run_placeholders("dist/app-{target}{exe_suffix}", &wasm),
            "dist/app-wasm32-wasip1.wasm"
        );
    }

    #[test]
    fn parses_build_and_run_cli_flags_via_clap() {
        let cli = Cli::try_parse_from([
            "xforge",
            "build",
            "-t",
            "x86_64-unknown-linux-gnu.2.31",
            "-t",
            "x86_64-pc-windows-msvc",
            "--strip",
            "--split-debug",
            "--json",
            "--",
            "--locked",
        ])
        .unwrap();

        match cli.command {
            Commands::Build(b) => {
                assert_eq!(b.targets.len(), 2);
                assert!(b.output.strip);
                assert!(b.output.split_debug);
                assert!(b.output.json);
                assert_eq!(b.extra_cargo_args, vec!["--locked"]);
            }
            other => panic!("expected Build, got {other:?}"),
        }

        let run_cli = Cli::try_parse_from([
            "xforge",
            "run",
            "-t",
            "x86_64-pc-windows-msvc",
            "--",
            "echo",
            "{target}{exe_suffix}",
        ])
        .unwrap();

        match run_cli.command {
            Commands::Run(r) => {
                assert_eq!(r.targets, vec!["x86_64-pc-windows-msvc"]);
                assert_eq!(r.command, vec!["echo", "{target}{exe_suffix}"]);
            }
            other => panic!("expected Run, got {other:?}"),
        }
    }
}
