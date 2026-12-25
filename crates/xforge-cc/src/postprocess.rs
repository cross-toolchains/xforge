//! Build post-processing: symbol stripping (`llvm-strip`), debug symbol splitting
//! (ELF `.debug`, Windows `.pdb`, Apple `.dSYM`), and pure-Rust Mach-O Universal
//! (fat binary) merging without external `lipo` / `llvm-lipo`.

use std::collections::HashSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use xtarget::TargetOs;

use crate::artifact::{ArtifactKind, BuildArtifact};

/// Options controlling post-build artifact transformations.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PostProcessOptions {
    /// Strip symbols from executables and dynamic libraries via `llvm-strip`.
    pub strip: bool,
    /// Extract / associate detached debug symbols (`.debug`, `.pdb`, `.dSYM`).
    pub split_debug: bool,
}

impl PostProcessOptions {
    pub const fn is_enabled(self) -> bool {
        self.strip || self.split_debug
    }
}

/// Applies requested post-processing (`--split-debug`, `--strip`) to `artifacts` in place.
///
/// When both `split_debug` and `strip` are enabled, `split_debug` runs first so debug
/// information is preserved in the detached file before the binary is stripped.
pub fn postprocess_artifacts(
    artifacts: &mut [BuildArtifact],
    opts: PostProcessOptions,
    extra_tool_dirs: &[PathBuf],
) -> Result<(), String> {
    if !opts.is_enabled() {
        return Ok(());
    }

    for artifact in artifacts.iter_mut() {
        if !matches!(
            artifact.kind,
            ArtifactKind::Executable | ArtifactKind::DynamicLib
        ) {
            continue;
        }
        if !artifact.path.is_file() {
            continue;
        }

        if opts.split_debug {
            split_debug_for_artifact(artifact, extra_tool_dirs)?;
        }
        if opts.strip {
            strip_artifact(artifact, extra_tool_dirs)?;
        }
    }
    Ok(())
}

/// Resolves an LLVM/binutils tool (e.g. `llvm-strip`, `llvm-objcopy`) from
/// `extra_tool_dirs`, Homebrew LLVM, managed `xllvm` cache, or `PATH`.
pub fn find_tool(names: &[&str], extra_tool_dirs: &[PathBuf]) -> Option<PathBuf> {
    let exe = if cfg!(windows) { ".exe" } else { "" };
    let mut dirs: Vec<PathBuf> = extra_tool_dirs.to_vec();
    dirs.push(PathBuf::from("/opt/homebrew/opt/llvm/bin"));
    dirs.push(PathBuf::from("/usr/local/opt/llvm/bin"));
    if let Some(managed) = xcompiler::xllvm::find_managed_llvm(
        &xcompiler::xllvm::default_cache_dir(),
        xcompiler::xllvm::DEFAULT_LLVM_VERSION,
    ) {
        dirs.push(managed.root.join("bin"));
    }
    if let Some(path_var) = env::var_os("PATH") {
        dirs.extend(env::split_paths(&path_var));
    }

    for name in names {
        let filename = format!("{name}{exe}");
        for dir in &dirs {
            let candidate = dir.join(&filename);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Strips symbols from a single executable or dynamic library using `llvm-strip` (fallback `strip`).
pub fn strip_artifact(artifact: &BuildArtifact, extra_tool_dirs: &[PathBuf]) -> Result<(), String> {
    // Windows MSVC binaries keep debug info in external `.pdb` files; stripping PE breaks nothing
    // when skipped, and `llvm-strip` on MSVC PE can strip COFF debug directory entries needed for PDB.
    if artifact.target.is_windows_msvc() {
        return Ok(());
    }

    let tool = find_tool(&["llvm-strip", "strip"], extra_tool_dirs)
        .ok_or_else(|| "unable to locate `llvm-strip` or `strip` for --strip".to_string())?;

    let mut cmd = Command::new(&tool);
    if artifact.kind == ArtifactKind::DynamicLib {
        cmd.arg("--strip-unneeded");
    }
    cmd.arg(&artifact.path);

    let status = cmd
        .status()
        .map_err(|e| format!("failed to launch `{}`: {e}", tool.display()))?;
    if !status.success() {
        return Err(format!(
            "`{}` failed on {} (exit code: {:?})",
            tool.display(),
            artifact.path.display(),
            status.code()
        ));
    }
    Ok(())
}

/// Splits or discovers detached debug symbols for `artifact` and populates `artifact.debug_symbols`.
pub fn split_debug_for_artifact(
    artifact: &mut BuildArtifact,
    extra_tool_dirs: &[PathBuf],
) -> Result<(), String> {
    if artifact.target.is_windows_msvc() {
        if let Some(pdb) = find_sibling_pdb(&artifact.path) {
            artifact.debug_symbols = Some(pdb);
        }
        return Ok(());
    }

    if artifact.target.is_apple() {
        let dsym = append_extension(&artifact.path, "dSYM");
        if !dsym.exists()
            && let Some(dsymutil) = find_tool(&["dsymutil", "llvm-dsymutil"], extra_tool_dirs)
        {
            let status = Command::new(&dsymutil)
                .arg(&artifact.path)
                .arg("-o")
                .arg(&dsym)
                .status()
                .map_err(|e| format!("failed to launch `{}`: {e}", dsymutil.display()))?;
            if !status.success() {
                return Err(format!(
                    "`{}` failed on {} (exit code: {:?})",
                    dsymutil.display(),
                    artifact.path.display(),
                    status.code()
                ));
            }
        }
        if dsym.exists() {
            artifact.debug_symbols = Some(dsym);
        }
        return Ok(());
    }

    // ELF targets (Linux, Android, OHOS, BSDs, etc.)
    if matches!(
        artifact.target.os(),
        TargetOs::Linux
            | TargetOs::Android
            | TargetOs::Ohos
            | TargetOs::FreeBsd
            | TargetOs::NetBsd
            | TargetOs::OpenBsd
            | TargetOs::DragonFly
    ) {
        let objcopy =
            find_tool(&["llvm-objcopy", "objcopy"], extra_tool_dirs).ok_or_else(|| {
                "unable to locate `llvm-objcopy` or `objcopy` for --split-debug".to_string()
            })?;
        let debug_path = append_extension(&artifact.path, "debug");

        run_objcopy(
            &objcopy,
            &[
                "--only-keep-debug".into(),
                artifact.path.display().to_string(),
                debug_path.display().to_string(),
            ],
        )?;
        run_objcopy(
            &objcopy,
            &["--strip-debug".into(), artifact.path.display().to_string()],
        )?;
        let debuglink_arg = format!("--add-gnu-debuglink={}", debug_path.display());
        run_objcopy(
            &objcopy,
            &[debuglink_arg, artifact.path.display().to_string()],
        )?;

        artifact.debug_symbols = Some(debug_path);
    }

    Ok(())
}

/// Discovers a sibling Windows `.pdb` file next to an MSVC executable or DLL.
///
/// Cargo / MSVC replaces hyphens with underscores in PDB names (`my-app.exe` -> `my_app.pdb`),
/// so both exact and underscore-normalized stems are checked.
pub fn find_sibling_pdb(binary: &Path) -> Option<PathBuf> {
    let direct = binary.with_extension("pdb");
    if direct.is_file() {
        return Some(direct);
    }
    let stem = binary.file_stem()?.to_str()?;
    if stem.contains('-') {
        let underscored = binary.with_file_name(format!("{}.pdb", stem.replace('-', "_")));
        if underscored.is_file() {
            return Some(underscored);
        }
    }
    None
}

fn append_extension(path: &Path, ext: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".");
    os.push(ext);
    PathBuf::from(os)
}

fn run_objcopy(objcopy: &Path, args: &[String]) -> Result<(), String> {
    let status = Command::new(objcopy)
        .args(args)
        .status()
        .map_err(|e| format!("failed to launch `{}`: {e}", objcopy.display()))?;
    if !status.success() {
        return Err(format!(
            "`{}` {:?} failed (exit code: {:?})",
            objcopy.display(),
            args,
            status.code()
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Pure-Rust Mach-O Universal (Fat Binary) Merger
// ---------------------------------------------------------------------------

const FAT_MAGIC: u32 = 0xcafe_babe;
const MH_MAGIC: u32 = 0xfeed_face;
const MH_CIGAM: u32 = 0xcefa_edfe;
const MH_MAGIC_64: u32 = 0xfeed_facf;
const MH_CIGAM_64: u32 = 0xcffa_edfe;

/// Alignment exponent `14` (`1 << 14 = 16384` bytes), required for Apple Silicon (arm64) pages
/// and universally accepted by macOS/iOS loaders on both Intel and Apple Silicon.
const MACHO_FAT_ALIGN_POW2: u32 = 14;
const MACHO_FAT_ALIGN_BYTES: u32 = 1 << MACHO_FAT_ALIGN_POW2;

/// Parsed Mach-O fat architecture entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FatArchEntry {
    pub cputype: u32,
    pub cpusubtype: u32,
    pub offset: u32,
    pub size: u32,
    pub align: u32,
}

fn parse_thin_macho_cpu(data: &[u8]) -> Result<(u32, u32), String> {
    if data.len() < 12 {
        return Err("Mach-O slice is too small (< 12 bytes)".to_string());
    }
    let magic = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
    match magic {
        // Big-endian Mach-O header
        MH_MAGIC | MH_MAGIC_64 => {
            let cputype = u32::from_be_bytes([data[4], data[5], data[6], data[7]]);
            let cpusubtype = u32::from_be_bytes([data[8], data[9], data[10], data[11]]);
            Ok((cputype, cpusubtype))
        }
        // Little-endian Mach-O header (x86_64, arm64)
        MH_CIGAM | MH_CIGAM_64 => {
            let cputype = u32::from_le_bytes([data[4], data[5], data[6], data[7]]);
            let cpusubtype = u32::from_le_bytes([data[8], data[9], data[10], data[11]]);
            Ok((cputype, cpusubtype))
        }
        FAT_MAGIC => Err("input is already a Mach-O Universal (fat) binary".to_string()),
        other => Err(format!(
            "input is not a thin Mach-O binary (magic: 0x{other:08x})"
        )),
    }
}

fn align_up(value: u32, align: u32) -> Result<u32, String> {
    let rem = value % align;
    if rem == 0 {
        Ok(value)
    } else {
        value
            .checked_add(align - rem)
            .ok_or_else(|| "Mach-O Universal binary exceeds 4 GiB 32-bit fat header limit".into())
    }
}

/// Merges two or more thin Mach-O slices in memory into a single Mach-O Universal (fat) binary.
///
/// Pure Rust implementation: requires no external `lipo` or `llvm-lipo` tool and runs identically
/// on Linux, Windows, and macOS hosts.
pub fn merge_macho_universal_bytes(slices: &[&[u8]]) -> Result<Vec<u8>, String> {
    if slices.len() < 2 {
        return Err("Mach-O Universal merge requires at least 2 thin Mach-O slices".to_string());
    }

    let nfat = u32::try_from(slices.len())
        .map_err(|_| "too many slices for Mach-O fat header".to_string())?;
    let header_len = 8u32
        .checked_add(nfat.checked_mul(20).ok_or("fat header size overflow")?)
        .ok_or("fat header size overflow")?;

    let mut seen_cpus = HashSet::new();
    let mut entries = Vec::with_capacity(slices.len());
    let mut cursor = align_up(header_len, MACHO_FAT_ALIGN_BYTES)?;

    for (idx, slice) in slices.iter().enumerate() {
        let (cputype, cpusubtype) =
            parse_thin_macho_cpu(slice).map_err(|e| format!("slice #{idx}: {e}"))?;
        if !seen_cpus.insert((cputype, cpusubtype)) {
            return Err(format!(
                "duplicate Mach-O architecture (cputype=0x{cputype:x}, cpusubtype=0x{cpusubtype:x})"
            ));
        }
        let size = u32::try_from(slice.len())
            .map_err(|_| format!("slice #{idx} exceeds 4 GiB 32-bit fat binary limit"))?;
        let offset = align_up(cursor, MACHO_FAT_ALIGN_BYTES)?;
        cursor = offset
            .checked_add(size)
            .ok_or("Mach-O Universal binary exceeds 4 GiB limit")?;
        entries.push(FatArchEntry {
            cputype,
            cpusubtype,
            offset,
            size,
            align: MACHO_FAT_ALIGN_POW2,
        });
    }

    let mut out = Vec::with_capacity(cursor as usize);
    out.extend_from_slice(&FAT_MAGIC.to_be_bytes());
    out.extend_from_slice(&nfat.to_be_bytes());
    for entry in &entries {
        out.extend_from_slice(&entry.cputype.to_be_bytes());
        out.extend_from_slice(&entry.cpusubtype.to_be_bytes());
        out.extend_from_slice(&entry.offset.to_be_bytes());
        out.extend_from_slice(&entry.size.to_be_bytes());
        out.extend_from_slice(&entry.align.to_be_bytes());
    }

    for (entry, slice) in entries.iter().zip(slices.iter()) {
        let target_offset = entry.offset as usize;
        if out.len() < target_offset {
            out.resize(target_offset, 0);
        }
        out.extend_from_slice(slice);
    }

    Ok(out)
}

/// Merges two or more thin Mach-O files on disk into a single Mach-O Universal binary at `output`.
pub fn merge_macho_universal(inputs: &[PathBuf], output: &Path) -> Result<(), String> {
    let mut buffers = Vec::with_capacity(inputs.len());
    for path in inputs {
        let bytes = fs::read(path)
            .map_err(|e| format!("failed to read Mach-O slice {}: {e}", path.display()))?;
        buffers.push(bytes);
    }
    let slice_refs: Vec<&[u8]> = buffers.iter().map(Vec::as_slice).collect();
    let merged = merge_macho_universal_bytes(&slice_refs)?;

    if let Some(parent) = output.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    fs::write(output, merged)
        .map_err(|e| format!("failed to write universal binary {}: {e}", output.display()))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = fs::metadata(&inputs[0]) {
            let mode = meta.permissions().mode();
            let _ = fs::set_permissions(output, fs::Permissions::from_mode(mode));
        }
    }
    Ok(())
}

/// Parses a Mach-O Universal (fat) header and returns its architecture entries.
pub fn parse_macho_fat_header(data: &[u8]) -> Result<Vec<FatArchEntry>, String> {
    if data.len() < 8 {
        return Err("data too short for Mach-O fat header".to_string());
    }
    let magic = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
    if magic != FAT_MAGIC {
        return Err(format!("not a Mach-O fat binary (magic: 0x{magic:08x})"));
    }
    let nfat = u32::from_be_bytes([data[4], data[5], data[6], data[7]]) as usize;
    let needed = 8 + nfat * 20;
    if data.len() < needed {
        return Err("truncated Mach-O fat header".to_string());
    }

    let mut entries = Vec::with_capacity(nfat);
    for i in 0..nfat {
        let base = 8 + i * 20;
        let read_u32 = |off: usize| {
            u32::from_be_bytes([
                data[base + off],
                data[base + off + 1],
                data[base + off + 2],
                data[base + off + 3],
            ])
        };
        entries.push(FatArchEntry {
            cputype: read_u32(0),
            cpusubtype: read_u32(4),
            offset: read_u32(8),
            size: read_u32(12),
            align: read_u32(16),
        });
    }
    Ok(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_macho64_le(cputype: u32, cpusubtype: u32, payload: &[u8]) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(&MH_MAGIC_64.to_le_bytes());
        buf.extend_from_slice(&cputype.to_le_bytes());
        buf.extend_from_slice(&cpusubtype.to_le_bytes());
        buf.extend_from_slice(payload);
        buf
    }

    #[test]
    fn merges_arm64_and_x86_64_into_valid_macho_universal() {
        const CPU_TYPE_X86_64: u32 = 0x0100_0007;
        const CPU_SUBTYPE_X86_64_ALL: u32 = 3;
        const CPU_TYPE_ARM64: u32 = 0x0100_000c;
        const CPU_SUBTYPE_ARM64_ALL: u32 = 0;

        let arm64 = fake_macho64_le(CPU_TYPE_ARM64, CPU_SUBTYPE_ARM64_ALL, b"arm64-payload");
        let x64 = fake_macho64_le(CPU_TYPE_X86_64, CPU_SUBTYPE_X86_64_ALL, b"x86_64-payload");

        let fat = merge_macho_universal_bytes(&[&arm64, &x64]).unwrap();
        let entries = parse_macho_fat_header(&fat).unwrap();
        assert_eq!(entries.len(), 2);

        assert_eq!(entries[0].cputype, CPU_TYPE_ARM64);
        assert_eq!(entries[0].cpusubtype, CPU_SUBTYPE_ARM64_ALL);
        assert_eq!(entries[0].offset, MACHO_FAT_ALIGN_BYTES);
        assert_eq!(entries[0].size as usize, arm64.len());
        assert_eq!(entries[0].align, MACHO_FAT_ALIGN_POW2);
        assert_eq!(
            &fat[entries[0].offset as usize..(entries[0].offset + entries[0].size) as usize],
            arm64.as_slice()
        );

        assert_eq!(entries[1].cputype, CPU_TYPE_X86_64);
        assert_eq!(entries[1].cpusubtype, CPU_SUBTYPE_X86_64_ALL);
        assert_eq!(entries[1].offset, MACHO_FAT_ALIGN_BYTES * 2);
        assert_eq!(entries[1].size as usize, x64.len());
        assert_eq!(
            &fat[entries[1].offset as usize..(entries[1].offset + entries[1].size) as usize],
            x64.as_slice()
        );
    }

    #[test]
    fn rejects_duplicate_arch_and_non_macho_inputs() {
        const CPU_TYPE_ARM64: u32 = 0x0100_000c;
        let a = fake_macho64_le(CPU_TYPE_ARM64, 0, b"a");
        let b = fake_macho64_le(CPU_TYPE_ARM64, 0, b"b");
        assert!(merge_macho_universal_bytes(&[&a, &b]).is_err());

        let elf = b"\x7fELF\x02\x01\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00";
        assert!(merge_macho_universal_bytes(&[&a, elf]).is_err());
    }

    #[test]
    fn finds_msvc_sibling_pdb_with_hyphen_normalization() {
        let tmp = env::temp_dir().join("xforge_pdb_test");
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        let exe = tmp.join("my-app.exe");
        let pdb = tmp.join("my_app.pdb");
        fs::write(&exe, b"MZ").unwrap();
        fs::write(&pdb, b"PDB").unwrap();

        assert_eq!(find_sibling_pdb(&exe), Some(pdb));
        let _ = fs::remove_dir_all(&tmp);
    }
}
