//! Compiler family detection inspired by `cc-rs`.
//!
//! Distinguishes GCC, upstream Clang, Apple Clang, `clang-cl`, and MSVC `cl.exe`
//! so flag translation and warning suppression behave predictably across hosts.

use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompilerFamily {
    Gnu,
    Clang,
    AppleClang,
    ClangCl,
    Msvc,
    Unknown,
}

impl CompilerFamily {
    pub fn is_like_msvc(self) -> bool {
        matches!(self, Self::Msvc | Self::ClangCl)
    }

    pub fn is_like_clang(self) -> bool {
        matches!(self, Self::Clang | Self::AppleClang | Self::ClangCl)
    }
}

/// Probes `compiler` by filename heuristics first, then `--version` output if needed.
pub fn detect_compiler_family(compiler: &Path) -> CompilerFamily {
    if let Some(stem) = compiler.file_stem().and_then(|s| s.to_str()) {
        let lower = stem.to_ascii_lowercase();
        if lower.contains("clang-cl") {
            return CompilerFamily::ClangCl;
        }
        if lower == "cl" {
            return CompilerFamily::Msvc;
        }
    }

    if let Ok(out) = Command::new(compiler).arg("--version").output() {
        let text = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        return parse_version_banner(&text);
    }

    CompilerFamily::Unknown
}

pub fn parse_version_banner(banner: &str) -> CompilerFamily {
    let lower = banner.to_ascii_lowercase();
    if lower.contains("apple clang") {
        CompilerFamily::AppleClang
    } else if lower.contains("clang") {
        CompilerFamily::Clang
    } else if lower.contains("microsoft (r) c/c++") {
        CompilerFamily::Msvc
    } else if lower.contains("free software foundation")
        || lower.contains("gcc")
        || lower.contains("g++")
    {
        CompilerFamily::Gnu
    } else {
        CompilerFamily::Unknown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifies_compiler_families_from_banners() {
        assert_eq!(
            parse_version_banner("Apple clang version 17.0.0 (clang-1700.0.13.3)"),
            CompilerFamily::AppleClang
        );
        assert_eq!(
            parse_version_banner("clang version 19.1.7"),
            CompilerFamily::Clang
        );
        assert_eq!(
            parse_version_banner(
                "x86_64-unknown-linux-gnu-gcc (GCC) 15.2.0\nCopyright (C) Free Software Foundation"
            ),
            CompilerFamily::Gnu
        );
        assert_eq!(
            parse_version_banner("Microsoft (R) C/C++ Optimizing Compiler Version 19.40"),
            CompilerFamily::Msvc
        );
    }
}
