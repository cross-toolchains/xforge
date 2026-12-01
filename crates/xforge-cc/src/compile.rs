//! First-class C/C++ compilation step with per-object CAS caching, `.d` depfile
//! tracking, parallel compilation, static archiving, and `compile_commands.json` export.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::target::{TargetEnv, TargetOs, TargetSpec};
use crate::toolchain::{ToolchainOptions, prepare_toolchain};
use xforge_cache::{CasStore, sha256_bytes};

/// Configuration for compiling a C/C++ static library.
#[derive(Debug, Clone)]
pub struct CLibRequest {
    pub name: String,
    pub project_dir: PathBuf,
    pub out_dir: PathBuf,
    pub target: TargetSpec,
    pub cpp: bool,
    pub sources: Vec<PathBuf>,
    pub include_dirs: Vec<PathBuf>,
    pub defines: Vec<String>,
    pub flags: Vec<String>,
    pub toolchain_opts: ToolchainOptions,
    pub emit_compile_commands: bool,
}

/// Summary returned after compiling and archiving a C/C++ library.
#[derive(Debug, Clone)]
pub struct CLibOutput {
    pub archive_path: PathBuf,
    pub compiled_count: usize,
    pub cached_count: usize,
    pub compile_commands_path: Option<PathBuf>,
}

struct CompileCommandEntry {
    directory: PathBuf,
    arguments: Vec<String>,
    file: PathBuf,
    output: PathBuf,
}

/// Compiles all sources in parallel using per-object SHA-256 CAS + `.d` depfiles,
/// archives them into a static library, and optionally writes `compile_commands.json`.
pub fn build_c_library(req: &CLibRequest) -> Result<CLibOutput, String> {
    if req.sources.is_empty() {
        return Err(format!("C library `{}` has no source files", req.name));
    }

    let tc = prepare_toolchain(&req.target, &req.toolchain_opts)?;
    let lower = req.target.env_lower();
    let is_msvc = req.target.os == TargetOs::Windows && req.target.env == TargetEnv::Msvc;

    let compiler = if req.cpp {
        tc.vars
            .get(&format!("CXX_{lower}"))
            .cloned()
            .unwrap_or_else(|| "c++".to_string())
    } else {
        tc.vars
            .get(&format!("CC_{lower}"))
            .cloned()
            .unwrap_or_else(|| "cc".to_string())
    };
    let archiver = tc
        .vars
        .get(&format!("AR_{lower}"))
        .cloned()
        .unwrap_or_else(|| if is_msvc { "llvm-lib" } else { "ar" }.to_string());

    let obj_dir = req.out_dir.join("obj").join(&req.name);
    fs::create_dir_all(&obj_dir)
        .map_err(|e| format!("failed to create {}: {e}", obj_dir.display()))?;

    let cas = CasStore::new(
        req.project_dir
            .join("target")
            .join("xforge-cache")
            .join("cas"),
    );
    let compiled_count = AtomicUsize::new(0);
    let cached_count = AtomicUsize::new(0);
    let errors: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let objects: Mutex<Vec<PathBuf>> = Mutex::new(Vec::with_capacity(req.sources.len()));
    let compdb: Mutex<Vec<CompileCommandEntry>> = Mutex::new(Vec::with_capacity(req.sources.len()));

    std::thread::scope(|scope| {
        for src_rel in &req.sources {
            let src_abs = if src_rel.is_absolute() {
                src_rel.clone()
            } else {
                req.project_dir.join(src_rel)
            };
            let compiler = &compiler;
            let tc_vars = &tc.vars;
            let obj_dir = &obj_dir;
            let cas = &cas;
            let compiled_count = &compiled_count;
            let cached_count = &cached_count;
            let errors = &errors;
            let objects = &objects;
            let compdb = &compdb;

            scope.spawn(move || {
                let res =
                    compile_one_object(req, compiler, tc_vars, is_msvc, &src_abs, obj_dir, cas);
                match res {
                    Ok((obj_path, was_cached, entry)) => {
                        if was_cached {
                            cached_count.fetch_add(1, Ordering::SeqCst);
                        } else {
                            compiled_count.fetch_add(1, Ordering::SeqCst);
                        }
                        objects.lock().unwrap().push(obj_path);
                        compdb.lock().unwrap().push(entry);
                    }
                    Err(err) => {
                        errors.lock().unwrap().push(err);
                    }
                }
            });
        }
    });

    let errs = errors.into_inner().unwrap();
    if !errs.is_empty() {
        return Err(errs.join("\n"));
    }

    let mut objs = objects.into_inner().unwrap();
    objs.sort();

    let archive_name = if is_msvc {
        format!("{}.lib", req.name)
    } else {
        format!("lib{}.a", req.name)
    };
    let archive_path = req.out_dir.join(archive_name);
    let compiled = compiled_count.load(Ordering::SeqCst);
    let cached = cached_count.load(Ordering::SeqCst);

    // Re-archive whenever any object was recompiled or the archive does not exist yet.
    if compiled > 0 || !archive_path.is_file() {
        let mut ar_cmd = Command::new(&archiver);
        ar_cmd.current_dir(&req.project_dir);
        for (k, v) in &tc.vars {
            ar_cmd.env(k, v);
        }
        if is_msvc {
            ar_cmd.arg(format!("/out:{}", archive_path.display()));
            for obj in &objs {
                ar_cmd.arg(obj);
            }
        } else {
            ar_cmd.arg("rcs").arg(&archive_path);
            for obj in &objs {
                ar_cmd.arg(obj);
            }
        }
        let status = ar_cmd
            .status()
            .map_err(|e| format!("failed to invoke archiver `{archiver}`: {e}"))?;
        if !status.success() {
            return Err(format!("archiver `{archiver}` failed for `{}`", req.name));
        }
    }

    let compile_commands_path = if req.emit_compile_commands {
        let mut entries = compdb.into_inner().unwrap();
        entries.sort_by(|a, b| a.file.cmp(&b.file));
        let path = req.out_dir.join("compile_commands.json");
        write_compile_commands(&path, &entries)?;
        Some(path)
    } else {
        None
    };

    eprintln!(
        "[xforge:c-lib] `{}` -> {} ({compiled} compiled, {cached} cached)",
        req.name,
        archive_path.display()
    );

    Ok(CLibOutput {
        archive_path,
        compiled_count: compiled,
        cached_count: cached,
        compile_commands_path,
    })
}

fn compile_one_object(
    req: &CLibRequest,
    compiler: &str,
    tc_vars: &std::collections::BTreeMap<String, String>,
    is_msvc: bool,
    src_abs: &Path,
    obj_dir: &Path,
    cas: &CasStore,
) -> Result<(PathBuf, bool, CompileCommandEntry), String> {
    let mut key_material = String::new();
    key_material.push_str(compiler);
    key_material.push('\n');
    key_material.push_str(&req.target.to_string());
    key_material.push('\n');
    key_material.push_str(&src_abs.display().to_string());
    for inc in &req.include_dirs {
        key_material.push_str("\n-I");
        key_material.push_str(&inc.display().to_string());
    }
    for def in &req.defines {
        key_material.push_str("\n-D");
        key_material.push_str(def);
    }
    for flag in &req.flags {
        key_material.push('\n');
        key_material.push_str(flag);
    }
    let step_key = sha256_bytes(key_material.as_bytes());
    let short_key = &step_key[..16];

    let stem = src_abs
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("unit");
    let obj_ext = if is_msvc { "obj" } else { "o" };
    let obj_path = obj_dir.join(format!("{stem}-{short_key}.{obj_ext}"));
    let dep_path = obj_dir.join(format!("{stem}-{short_key}.d"));

    let mut args = Vec::new();
    for inc in &req.include_dirs {
        let inc_abs = if inc.is_absolute() {
            inc.clone()
        } else {
            req.project_dir.join(inc)
        };
        if is_msvc {
            args.push(format!("/I{}", inc_abs.display()));
        } else {
            args.push("-I".to_string());
            args.push(inc_abs.display().to_string());
        }
    }
    for def in &req.defines {
        if is_msvc {
            args.push(format!("/D{def}"));
        } else {
            args.push(format!("-D{def}"));
        }
    }
    args.extend(req.flags.iter().cloned());

    if is_msvc {
        args.push("/c".to_string());
        args.push(format!("/Fo{}", obj_path.display()));
        args.push(src_abs.display().to_string());
    } else {
        args.push("-MD".to_string());
        args.push("-MF".to_string());
        args.push(dep_path.display().to_string());
        args.push("-c".to_string());
        args.push(src_abs.display().to_string());
        args.push("-o".to_string());
        args.push(obj_path.display().to_string());
    }

    let mut full_args = Vec::with_capacity(args.len() + 1);
    full_args.push(compiler.to_string());
    full_args.extend(args.iter().cloned());

    let entry = CompileCommandEntry {
        directory: req.project_dir.clone(),
        arguments: full_args,
        file: src_abs.to_path_buf(),
        output: obj_path.clone(),
    };

    if cas.try_restore(&step_key, &req.project_dir) {
        return Ok((obj_path, true, entry));
    }

    let mut cmd = Command::new(compiler);
    cmd.current_dir(&req.project_dir).args(&args);
    for (k, v) in tc_vars {
        cmd.env(k, v);
    }
    let status = cmd.status().map_err(|e| {
        format!(
            "failed to invoke `{compiler}` on {}: {e}",
            src_abs.display()
        )
    })?;
    if !status.success() {
        return Err(format!("compilation failed for {}", src_abs.display()));
    }

    let depfile_opt = (!is_msvc && dep_path.is_file()).then_some(dep_path.as_path());
    cas.record(
        &step_key,
        &req.project_dir,
        std::slice::from_ref(&src_abs.to_path_buf()),
        depfile_opt,
        std::slice::from_ref(&obj_path),
    )?;

    Ok((obj_path, false, entry))
}

fn write_compile_commands(path: &Path, entries: &[CompileCommandEntry]) -> Result<(), String> {
    let mut json = String::from("[\n");
    for (i, entry) in entries.iter().enumerate() {
        json.push_str("  {\n");
        json.push_str(&format!(
            "    \"directory\": \"{}\",\n",
            json_escape(&entry.directory.display().to_string())
        ));
        json.push_str("    \"arguments\": [");
        for (j, arg) in entry.arguments.iter().enumerate() {
            if j > 0 {
                json.push_str(", ");
            }
            json.push('"');
            json.push_str(&json_escape(arg));
            json.push('"');
        }
        json.push_str("],\n");
        json.push_str(&format!(
            "    \"file\": \"{}\",\n",
            json_escape(&entry.file.display().to_string())
        ));
        json.push_str(&format!(
            "    \"output\": \"{}\"\n",
            json_escape(&entry.output.display().to_string())
        ));
        if i + 1 < entries.len() {
            json.push_str("  },\n");
        } else {
            json.push_str("  }\n");
        }
    }
    json.push_str("]\n");
    fs::write(path, json).map_err(|e| format!("failed to write {}: {e}", path.display()))
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compiles_c_lib_with_cas_and_depfile_invalidation() {
        let tmp = std::env::temp_dir().join("xforge_clib_test");
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(tmp.join("include")).unwrap();
        fs::create_dir_all(tmp.join("src")).unwrap();

        fs::write(
            tmp.join("include/math.h"),
            "#define SCALE 2\nint mul(int x);\n",
        )
        .unwrap();
        fs::write(
            tmp.join("src/math.c"),
            "#include \"math.h\"\nint mul(int x) { return x * SCALE; }\n",
        )
        .unwrap();

        let target = if cfg!(target_os = "macos") {
            TargetSpec::parse("aarch64-apple-darwin")
        } else {
            TargetSpec::parse("x86_64-unknown-linux-gnu")
        };

        let req = CLibRequest {
            name: "demo_math".to_string(),
            project_dir: tmp.clone(),
            out_dir: tmp.join("out"),
            target,
            cpp: false,
            sources: vec![PathBuf::from("src/math.c")],
            include_dirs: vec![PathBuf::from("include")],
            defines: vec!["DEMO=1".to_string()],
            flags: vec!["-O2".to_string()],
            toolchain_opts: ToolchainOptions::default(),
            emit_compile_commands: true,
        };

        // 1st build: cold compile.
        let r1 = build_c_library(&req).unwrap();
        assert_eq!(r1.compiled_count, 1);
        assert_eq!(r1.cached_count, 0);
        assert!(r1.archive_path.is_file());
        let compdb = r1.compile_commands_path.unwrap();
        let compdb_text = fs::read_to_string(&compdb).unwrap();
        assert!(compdb_text.contains("src/math.c"));
        assert!(compdb_text.contains("-DDEMO=1"));

        // 2nd build: full CAS hit.
        let r2 = build_c_library(&req).unwrap();
        assert_eq!(r2.compiled_count, 0);
        assert_eq!(r2.cached_count, 1);

        // Mutate transitive header -> `.d` depfile invalidates CAS.
        fs::write(
            tmp.join("include/math.h"),
            "#define SCALE 3\nint mul(int x);\n",
        )
        .unwrap();
        let r3 = build_c_library(&req).unwrap();
        assert_eq!(r3.compiled_count, 1);
        assert_eq!(r3.cached_count, 0);

        let _ = fs::remove_dir_all(&tmp);
    }
}
