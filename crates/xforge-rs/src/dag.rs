//! Two-phase `forge.rs` Build Runner bootstrapper and DAG engine.
//!
//! Mirrors `zig build`'s Configure -> Make split:
//! 1. Compiles `<project>/forge.rs` together with the zero-dependency build API prelude
//!    into a content-hashed runner binary cached under `target/xforge-cache/runner/`.
//! 2. Runs `build(&mut Build)` to construct an explicit `Step` DAG with `LazyPath` edges.
//! 3. Topologically sorts and executes the DAG (detecting cycles before running steps).

use std::fs;
use std::path::Path;
use std::process::Command;

use xforge_cache::sha256_bytes;
use xforge_cc::ToolchainOptions;

/// Minimal embedded build API prelude injected when compiling a project's `forge.rs`.
/// Keeps `forge.rs` zero-dependency and fast to compile while providing Configure -> Make DAG semantics.
const BUILD_API_PRELUDE: &str = r#"
pub mod xforge_api {
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub struct StepId(pub usize);

    #[derive(Debug, Clone)]
    pub enum LazyPath {
        Src(PathBuf),
        Generated { step: StepId, rel: PathBuf },
    }

    pub enum StepKind {
        WriteFile { path: PathBuf, contents: String },
        Run { program: String, args: Vec<String> },
        CLibrary {
            name: String,
            sources: Vec<String>,
            include_dirs: Vec<String>,
            defines: Vec<String>,
            flags: Vec<String>,
            cpp: bool,
        },
        CargoBuild { targets: Vec<String>, release: bool, extra_args: Vec<String> },
    }

    pub struct Step {
        pub id: StepId,
        pub name: String,
        pub deps: Vec<StepId>,
        pub kind: StepKind,
    }

    pub struct Build {
        pub project_dir: PathBuf,
        pub cache_dir: PathBuf,
        pub xforge_bin: PathBuf,
        pub cli_targets: Vec<String>,
        pub release: bool,
        pub toolchain_args: Vec<String>,
        steps: Vec<Step>,
    }

    impl Build {
        pub fn new(
            project_dir: PathBuf,
            cache_dir: PathBuf,
            xforge_bin: PathBuf,
            cli_targets: Vec<String>,
            release: bool,
            toolchain_args: Vec<String>,
        ) -> Self {
            Self {
                project_dir,
                cache_dir,
                xforge_bin,
                cli_targets,
                release,
                toolchain_args,
                steps: Vec::new(),
            }
        }

        pub fn path(&self, rel: impl Into<PathBuf>) -> LazyPath {
            LazyPath::Src(self.project_dir.join(rel.into()))
        }

        pub fn add_write_file(&mut self, name: &str, rel_path: impl Into<PathBuf>, contents: impl Into<String>) -> (StepId, LazyPath) {
            let rel = rel_path.into();
            let id = StepId(self.steps.len());
            self.steps.push(Step {
                id,
                name: name.to_string(),
                deps: Vec::new(),
                kind: StepKind::WriteFile {
                    path: self.cache_dir.join("gen").join(&rel),
                    contents: contents.into(),
                },
            });
            (id, LazyPath::Generated { step: id, rel })
        }

        pub fn add_run(&mut self, name: &str, program: impl Into<String>, args: Vec<String>) -> StepId {
            let id = StepId(self.steps.len());
            self.steps.push(Step {
                id,
                name: name.to_string(),
                deps: Vec::new(),
                kind: StepKind::Run {
                    program: program.into(),
                    args,
                },
            });
            id
        }

        pub fn add_c_library(
            &mut self,
            name: &str,
            sources: Vec<String>,
            include_dirs: Vec<String>,
            defines: Vec<String>,
            flags: Vec<String>,
            cpp: bool,
        ) -> (StepId, LazyPath) {
            let id = StepId(self.steps.len());
            let lib_rel = PathBuf::from("clib").join(format!("lib{name}.a"));
            self.steps.push(Step {
                id,
                name: format!("c-lib:{name}"),
                deps: Vec::new(),
                kind: StepKind::CLibrary {
                    name: name.to_string(),
                    sources,
                    include_dirs,
                    defines,
                    flags,
                    cpp,
                },
            });
            (id, LazyPath::Generated { step: id, rel: lib_rel })
        }

        pub fn add_cargo_build(&mut self, name: &str, targets: Vec<String>) -> StepId {
            let id = StepId(self.steps.len());
            let effective_targets = if self.cli_targets.is_empty() {
                targets
            } else {
                self.cli_targets.clone()
            };
            self.steps.push(Step {
                id,
                name: name.to_string(),
                deps: Vec::new(),
                kind: StepKind::CargoBuild {
                    targets: effective_targets,
                    release: self.release,
                    extra_args: Vec::new(),
                },
            });
            id
        }

        pub fn depend_on(&mut self, step: StepId, dep: StepId) {
            if let Some(s) = self.steps.get_mut(step.0) {
                s.deps.push(dep);
            }
        }

        pub fn resolve(&self, path: &LazyPath) -> PathBuf {
            match path {
                LazyPath::Src(p) => p.clone(),
                LazyPath::Generated { rel, .. } => self.cache_dir.join("gen").join(rel),
            }
        }

        pub fn execute(&self) -> Result<(), String> {
            // Validate acyclicity before spawning any worker threads.
            let _ = self.topo_sort()?;
            let total = self.steps.len();
            if total == 0 {
                return Ok(());
            }

            let mut remaining_deps: Vec<usize> = self.steps.iter().map(|s| s.deps.len()).collect();
            let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); total];
            for step in &self.steps {
                for dep in &step.deps {
                    dependents[dep.0].push(step.id.0);
                }
            }

            let mut ready: Vec<usize> = remaining_deps
                .iter()
                .enumerate()
                .filter_map(|(i, &deg)| if deg == 0 { Some(i) } else { None })
                .collect();

            let mut completed = 0usize;
            while !ready.is_empty() {
                let wave = std::mem::take(&mut ready);
                let wave_errors: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());
                let done_counter = std::sync::atomic::AtomicUsize::new(completed);

                std::thread::scope(|scope| {
                    for &idx in &wave {
                        let step = &self.steps[idx];
                        let wave_errors = &wave_errors;
                        let done_counter = &done_counter;
                        scope.spawn(move || {
                            match self.run_single_step(step) {
                                Ok(cached) => {
                                    let n = done_counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                                    let tag = if cached { "cached" } else { "ok" };
                                    eprintln!("[xforge:make {n}/{total}] `{}` ({tag})", step.name);
                                }
                                Err(err) => {
                                    eprintln!("[xforge:make] `{}` FAILED: {err}", step.name);
                                    wave_errors.lock().unwrap().push(err);
                                }
                            }
                        });
                    }
                });

                let errs = wave_errors.into_inner().unwrap();
                if !errs.is_empty() {
                    return Err(errs.join("; "));
                }

                completed += wave.len();
                for idx in wave {
                    for &next in &dependents[idx] {
                        remaining_deps[next] -= 1;
                        if remaining_deps[next] == 0 {
                            ready.push(next);
                        }
                    }
                }
            }

            Ok(())
        }

        fn run_single_step(&self, step: &Step) -> Result<bool, String> {
            match &step.kind {
                StepKind::WriteFile { path, contents } => {
                    if let Ok(existing) = fs::read_to_string(path) {
                        if existing == *contents {
                            return Ok(true);
                        }
                    }
                    if let Some(parent) = path.parent() {
                        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                    }
                    fs::write(path, contents).map_err(|e| e.to_string())?;
                    Ok(false)
                }
                StepKind::Run { program, args } => {
                    let status = Command::new(program)
                        .current_dir(&self.project_dir)
                        .args(args)
                        .status()
                        .map_err(|e| format!("failed to run `{program}`: {e}"))?;
                    if !status.success() {
                        return Err(format!("step `{}` failed", step.name));
                    }
                    Ok(false)
                }
                StepKind::CLibrary {
                    name,
                    sources,
                    include_dirs,
                    defines,
                    flags,
                    cpp,
                } => {
                    let mut cmd = Command::new(&self.xforge_bin);
                    cmd.arg("c-lib")
                        .arg("-C")
                        .arg(&self.project_dir)
                        .arg("--name")
                        .arg(name)
                        .arg("--out-dir")
                        .arg(self.cache_dir.join("gen").join("clib"));
                    if *cpp {
                        cmd.arg("--cpp");
                    }
                    if let Some(first_target) = self.cli_targets.first() {
                        cmd.arg("-t").arg(first_target);
                    }
                    for tc_arg in &self.toolchain_args {
                        cmd.arg(tc_arg);
                    }
                    for s in sources {
                        cmd.arg("--src").arg(s);
                    }
                    for i in include_dirs {
                        cmd.arg("-I").arg(i);
                    }
                    for d in defines {
                        cmd.arg("-D").arg(d);
                    }
                    for f in flags {
                        cmd.arg("--flag").arg(f);
                    }
                    let status = cmd
                        .status()
                        .map_err(|e| format!("failed to run xforge c-lib step: {e}"))?;
                    if !status.success() {
                        return Err(format!("c-lib step `{}` failed", step.name));
                    }
                    Ok(false)
                }
                StepKind::CargoBuild { targets, release, extra_args } => {
                    let mut cmd = Command::new(&self.xforge_bin);
                    cmd.arg("build")
                        .arg("--no-script")
                        .arg("-C")
                        .arg(&self.project_dir);
                    if *release {
                        cmd.arg("--release");
                    }
                    for t in targets {
                        cmd.arg("-t").arg(t);
                    }
                    for tc_arg in &self.toolchain_args {
                        cmd.arg(tc_arg);
                    }
                    for a in extra_args {
                        cmd.arg(a);
                    }
                    let status = cmd
                        .status()
                        .map_err(|e| format!("failed to run xforge cargo step: {e}"))?;
                    if !status.success() {
                        return Err(format!("cargo step `{}` failed", step.name));
                    }
                    Ok(false)
                }
            }
        }

        fn topo_sort(&self) -> Result<Vec<StepId>, String> {
            let mut state: BTreeMap<usize, u8> = BTreeMap::new();
            let mut order = Vec::with_capacity(self.steps.len());

            fn visit(
                id: usize,
                steps: &[Step],
                state: &mut BTreeMap<usize, u8>,
                order: &mut Vec<StepId>,
            ) -> Result<(), String> {
                match state.get(&id).copied().unwrap_or(0) {
                    1 => return Err(format!("cycle detected in build DAG at step `{}`", steps[id].name)),
                    2 => return Ok(()),
                    _ => {}
                }
                state.insert(id, 1);
                for dep in &steps[id].deps {
                    visit(dep.0, steps, state, order)?;
                }
                state.insert(id, 2);
                order.push(StepId(id));
                Ok(())
            }

            for step in &self.steps {
                visit(step.id.0, &self.steps, &mut state, &mut order)?;
            }
            Ok(order)
        }
    }
}

pub use xforge_api::{Build, LazyPath, StepId};
"#;

const RUNNER_HARNESS_MAIN: &str = r#"
fn main() -> std::process::ExitCode {
    let mut args = std::env::args().skip(1);
    let project_dir = std::path::PathBuf::from(args.next().expect("project_dir"));
    let cache_dir = std::path::PathBuf::from(args.next().expect("cache_dir"));
    let xforge_bin = std::path::PathBuf::from(args.next().expect("xforge_bin"));
    let release = args.next().as_deref() == Some("1");
    let cli_targets: Vec<String> = args.collect();

    let tc_count: usize = std::env::var("XFORGE_TC_ARGS_COUNT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut toolchain_args = Vec::with_capacity(tc_count);
    for i in 0..tc_count {
        if let Ok(val) = std::env::var(format!("XFORGE_TC_ARG_{i}")) {
            toolchain_args.push(val);
        }
    }

    let mut b = Build::new(
        project_dir,
        cache_dir,
        xforge_bin,
        cli_targets,
        release,
        toolchain_args,
    );
    build(&mut b);
    match b.execute() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("[xforge:runner] error: {e}");
            std::process::ExitCode::FAILURE
        }
    }
}
"#;

/// Compiles (with hash-based caching) and executes `<project_dir>/forge.rs`.
pub fn run_forge_script(
    project_dir: &Path,
    rustc: &Path,
    xforge_bin: &Path,
    targets: &[String],
    release: bool,
    toolchain_opts: &ToolchainOptions,
) -> Result<(), String> {
    let script_path = project_dir.join("forge.rs");
    let user_src = fs::read_to_string(&script_path)
        .map_err(|e| format!("failed to read {}: {e}", script_path.display()))?;

    let cache_dir = project_dir.join("target").join("xforge-cache");
    let runner_dir = cache_dir.join("runner");
    fs::create_dir_all(&runner_dir)
        .map_err(|e| format!("failed to create {}: {e}", runner_dir.display()))?;

    let digest = sha256_bytes(format!("{BUILD_API_PRELUDE}\n{user_src}").as_bytes());
    let key = &digest[..16];

    let bin_name = if cfg!(windows) {
        format!("runner-{key}.exe")
    } else {
        format!("runner-{key}")
    };
    let runner_bin = runner_dir.join(bin_name);

    if !runner_bin.is_file() {
        eprintln!("[xforge] compiling forge.rs runner ({key})...");
        let combined_src = format!("{BUILD_API_PRELUDE}\n{user_src}\n{RUNNER_HARNESS_MAIN}");
        let combined_path = runner_dir.join(format!("runner-{key}.rs"));
        fs::write(&combined_path, combined_src)
            .map_err(|e| format!("failed to write {}: {e}", combined_path.display()))?;

        let status = Command::new(rustc)
            .arg("--edition=2024")
            .arg("-O")
            .arg(&combined_path)
            .arg("-o")
            .arg(&runner_bin)
            .status()
            .map_err(|e| format!("failed to invoke `{}`: {e}", rustc.display()))?;
        if !status.success() {
            return Err("failed to compile forge.rs".to_string());
        }
    } else {
        eprintln!("[xforge] reusing cached forge.rs runner ({key})");
    }

    let mut cmd = Command::new(&runner_bin);
    cmd.arg(project_dir)
        .arg(&cache_dir)
        .arg(xforge_bin)
        .arg(if release { "1" } else { "0" });
    for t in targets {
        cmd.arg(t);
    }
    let tc_args = toolchain_opts.to_cli_args();
    cmd.env("XFORGE_TC_ARGS_COUNT", tc_args.len().to_string());
    for (i, arg) in tc_args.iter().enumerate() {
        cmd.env(format!("XFORGE_TC_ARG_{i}"), arg);
    }

    let status = cmd
        .status()
        .map_err(|e| format!("failed to run {}: {e}", runner_bin.display()))?;
    if !status.success() {
        return Err(format!(
            "forge.rs runner exited with status {:?}",
            status.code()
        ));
    }
    Ok(())
}
