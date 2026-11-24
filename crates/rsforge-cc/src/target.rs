//! Target triple parsing and cross-toolchain target mapping.
//!
//! Normalizes Rust target triples into platform categories and backend-specific
//! prefixes (LLVM/MSVC, MinGW, Linux GNU/musl, Android NDK, and Apple SDKs).

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetOs {
    MacOs,
    Ios,
    Android,
    Linux,
    Windows,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetEnv {
    Gnu,
    Msvc,
    Musl,
    None,
}

#[derive(Debug, Clone)]
pub struct TargetSpec {
    /// Target triple passed to `cargo --target` (without optional ABI version suffix).
    pub cargo_triple: String,
    /// Optional glibc version suffix (e.g. `2.17` from `x86_64-unknown-linux-gnu.2.17`).
    pub glibc_version: Option<String>,
    pub os: TargetOs,
    pub env: TargetEnv,
}

impl TargetSpec {
    pub fn parse(raw: &str) -> Self {
        let (cargo_triple, glibc_version) = if let Some((base, ver)) = raw.split_once('.') {
            if base.contains("linux-gnu") {
                (base.to_string(), Some(ver.to_string()))
            } else {
                (raw.to_string(), None)
            }
        } else {
            (raw.to_string(), None)
        };

        let os = if cargo_triple.contains("apple-darwin") {
            TargetOs::MacOs
        } else if cargo_triple.contains("apple-ios") {
            TargetOs::Ios
        } else if cargo_triple.contains("android") {
            TargetOs::Android
        } else if cargo_triple.contains("linux") {
            TargetOs::Linux
        } else if cargo_triple.contains("windows") {
            TargetOs::Windows
        } else {
            TargetOs::Other
        };

        let env = if cargo_triple.ends_with("-msvc") {
            TargetEnv::Msvc
        } else if cargo_triple.ends_with("-musl") {
            TargetEnv::Musl
        } else if cargo_triple.ends_with("-gnu") || cargo_triple.ends_with("-gnullvm") {
            TargetEnv::Gnu
        } else {
            TargetEnv::None
        };

        Self {
            cargo_triple,
            glibc_version,
            os,
            env,
        }
    }

    /// Cargo environment variable suffix using underscores (e.g. `x86_64_unknown_linux_gnu`).
    pub fn env_lower(&self) -> String {
        self.cargo_triple.replace('-', "_")
    }

    /// Cargo environment variable suffix in uppercase (e.g. `X86_64_UNKNOWN_LINUX_GNU`).
    pub fn env_upper(&self) -> String {
        self.cargo_triple.replace('-', "_").to_ascii_uppercase()
    }

    /// Maps a Windows GNU Rust triple to its `llvm-mingw` tool prefix.
    pub fn mingw_prefix(&self) -> Result<&'static str, String> {
        match self.cargo_triple.as_str() {
            "x86_64-pc-windows-gnu" => Ok("x86_64-w64-mingw32"),
            "aarch64-pc-windows-gnullvm" => Ok("aarch64-w64-mingw32"),
            "i686-pc-windows-gnu" => Ok("i686-w64-mingw32"),
            other => Err(format!("unsupported windows-gnu target `{other}`")),
        }
    }

    /// Maps a Windows MSVC Rust triple to the xwin `lib/<arch>` directory name.
    pub fn msvc_arch_dir(&self) -> Result<&'static str, String> {
        match self.cargo_triple.as_str() {
            "x86_64-pc-windows-msvc" => Ok("x86_64"),
            "aarch64-pc-windows-msvc" => Ok("aarch64"),
            "i686-pc-windows-msvc" => Ok("x86"),
            other => Err(format!("unsupported windows-msvc target `{other}`")),
        }
    }

    /// Maps an Android Rust triple to its NDK clang prefix.
    pub fn android_clang_triple(&self) -> Result<&'static str, String> {
        match self.cargo_triple.as_str() {
            "aarch64-linux-android" => Ok("aarch64-linux-android"),
            "armv7-linux-androideabi" => Ok("armv7a-linux-androideabi"),
            "x86_64-linux-android" => Ok("x86_64-linux-android"),
            "i686-linux-android" => Ok("i686-linux-android"),
            other => Err(format!("unsupported android target `{other}`")),
        }
    }

    pub fn is_ios_simulator(&self) -> bool {
        self.cargo_triple.ends_with("-sim") || self.cargo_triple.starts_with("x86_64-apple-ios")
    }
}

impl fmt::Display for TargetSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.glibc_version {
            Some(ver) => write!(f, "{}.{}", self.cargo_triple, ver),
            None => write!(f, "{}", self.cargo_triple),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_linux_glibc_version() {
        let spec = TargetSpec::parse("x86_64-unknown-linux-gnu.2.17");
        assert_eq!(spec.cargo_triple, "x86_64-unknown-linux-gnu");
        assert_eq!(spec.glibc_version.as_deref(), Some("2.17"));
        assert_eq!(spec.os, TargetOs::Linux);
        assert_eq!(spec.env, TargetEnv::Gnu);

        let musl = TargetSpec::parse("x86_64-unknown-linux-musl");
        assert_eq!(musl.os, TargetOs::Linux);
        assert_eq!(musl.env, TargetEnv::Musl);
    }

    #[test]
    fn parses_windows_gnu_and_msvc_targets() {
        let gnu = TargetSpec::parse("x86_64-pc-windows-gnu");
        assert_eq!(gnu.os, TargetOs::Windows);
        assert_eq!(gnu.env, TargetEnv::Gnu);
        assert_eq!(gnu.mingw_prefix().unwrap(), "x86_64-w64-mingw32");

        let msvc = TargetSpec::parse("aarch64-pc-windows-msvc");
        assert_eq!(msvc.os, TargetOs::Windows);
        assert_eq!(msvc.env, TargetEnv::Msvc);
        assert_eq!(msvc.msvc_arch_dir().unwrap(), "aarch64");
    }

    #[test]
    fn parses_android_target() {
        let and = TargetSpec::parse("armv7-linux-androideabi");
        assert_eq!(and.os, TargetOs::Android);
        assert_eq!(and.android_clang_triple().unwrap(), "armv7a-linux-androideabi");
    }
}
