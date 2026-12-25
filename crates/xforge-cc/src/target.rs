//! Target triple parsing and cross-toolchain target mapping powered by [`xtarget`].
//!
//! Normalizes Rust, LLVM/Clang, GNU/GCC, and Zig target triples (plus optional
//! version qualifiers such as `.2.31`, `android24`, and `ios16.0`) into a
//! [`TargetSpec`] used across `xforge-cc`, `xforge-rs`, and `xforge`.

use std::fmt;

use xtarget::{Libc, Target, TargetOs as XTargetOs};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetOs {
    MacOs,
    Ios,
    Android,
    Ohos,
    Linux,
    Windows,
    Wasm,
    BareMetal,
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
    /// Canonical Rust/Cargo target triple (without optional ABI version suffix).
    pub cargo_triple: String,
    /// Optional glibc version suffix (e.g. `2.31` from `x86_64-unknown-linux-gnu.2.31`).
    pub glibc_version: Option<String>,
    /// Optional Android API level suffix (e.g. `24` from `aarch64-linux-android24`).
    pub android_api: Option<u32>,
    /// Optional minimum OS deployment version (e.g. `16.0` from `aarch64-apple-ios16.0`).
    pub min_os_version: Option<String>,
    pub os: TargetOs,
    pub env: TargetEnv,
    /// Parsed `xtarget::Target` metadata when recognized.
    pub inner: Option<Target>,
}

impl TargetSpec {
    pub fn parse(raw: &str) -> Self {
        if let Ok(parsed) = Target::parse_loose(raw) {
            let os = match parsed.os() {
                XTargetOs::MacOs => TargetOs::MacOs,
                XTargetOs::Ios => TargetOs::Ios,
                XTargetOs::Android => TargetOs::Android,
                XTargetOs::Ohos => TargetOs::Ohos,
                XTargetOs::Linux => TargetOs::Linux,
                XTargetOs::Windows => TargetOs::Windows,
                XTargetOs::Wasi | XTargetOs::Emscripten | XTargetOs::WasmFreestanding => {
                    TargetOs::Wasm
                }
                XTargetOs::BareMetal => TargetOs::BareMetal,
                _ => TargetOs::Other,
            };
            let env = match parsed.libc() {
                Libc::Msvc => TargetEnv::Msvc,
                Libc::Musl => TargetEnv::Musl,
                Libc::Glibc => TargetEnv::Gnu,
                _ if parsed.as_str().ends_with("-gnu") || parsed.as_str().ends_with("-gnullvm") => {
                    TargetEnv::Gnu
                }
                _ => TargetEnv::None,
            };
            let q = parsed.qualifier();
            return Self {
                cargo_triple: parsed.as_str().to_string(),
                glibc_version: q.and_then(|q| q.glibc.clone()),
                android_api: q.and_then(|q| q.android_api),
                min_os_version: q.and_then(|q| q.min_os_version.clone()),
                os,
                env,
                inner: Some(parsed),
            };
        }

        // Fallback for custom/unrecognized triples
        Self {
            cargo_triple: raw.to_string(),
            glibc_version: None,
            android_api: None,
            min_os_version: None,
            os: TargetOs::Other,
            env: TargetEnv::None,
            inner: None,
        }
    }

    /// Cargo/cc-rs environment variable suffix using underscores (e.g. `x86_64_unknown_linux_gnu`).
    pub fn env_lower(&self) -> String {
        self.cargo_triple.replace('-', "_")
    }

    /// Cargo environment variable suffix in uppercase (e.g. `X86_64_UNKNOWN_LINUX_GNU`).
    pub fn env_upper(&self) -> String {
        self.cargo_triple.replace('-', "_").to_ascii_uppercase()
    }

    pub fn is_ios_simulator(&self) -> bool {
        self.cargo_triple.ends_with("-sim") || self.cargo_triple.starts_with("x86_64-apple-ios")
    }

    /// Executable file extension for this target (`".exe"`, `".efi"`, `".wasm"`, or `""`).
    pub fn exe_suffix(&self) -> &'static str {
        if let Some(inner) = &self.inner {
            return inner.exe_suffix();
        }
        match self.os {
            TargetOs::Windows => ".exe",
            TargetOs::Wasm => ".wasm",
            _ => "",
        }
    }

    /// Dynamic library file extension (`".dll"`, `".dylib"`, `".so"`, `".wasm"`).
    pub fn dylib_suffix(&self) -> &'static str {
        if let Some(inner) = &self.inner {
            return inner.dylib_suffix();
        }
        match self.os {
            TargetOs::Windows => ".dll",
            TargetOs::MacOs | TargetOs::Ios => ".dylib",
            TargetOs::Wasm => ".wasm",
            _ => ".so",
        }
    }

    /// Static library file extension (`".lib"` on Windows MSVC, `".a"` elsewhere).
    pub fn staticlib_suffix(&self) -> &'static str {
        if let Some(inner) = &self.inner {
            return inner.staticlib_suffix();
        }
        if self.os == TargetOs::Windows && self.env == TargetEnv::Msvc {
            ".lib"
        } else {
            ".a"
        }
    }

    /// LLVM/Clang `--target=` triple string.
    pub fn llvm_triple(&self) -> String {
        if let Some(inner) = &self.inner {
            inner.llvm_triple().into_owned()
        } else {
            self.cargo_triple.clone()
        }
    }

    /// Returns the underlying `xtarget::Target`, parsing `cargo_triple` or falling back to host.
    pub fn to_xtarget(&self) -> Target {
        if let Some(inner) = &self.inner {
            return inner.clone();
        }
        Target::parse_loose(&self.cargo_triple).unwrap_or_else(|_| Target::host())
    }
}

impl fmt::Display for TargetSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(ver) = &self.glibc_version {
            return write!(f, "{}.{}", self.cargo_triple, ver);
        }
        if let Some(api) = self.android_api {
            return write!(f, "{}{}", self.cargo_triple, api);
        }
        if let Some(ver) = &self.min_os_version {
            for marker in [
                "-apple-ios",
                "-apple-darwin",
                "-apple-tvos",
                "-apple-watchos",
                "-apple-visionos",
            ] {
                if let Some(pos) = self.cargo_triple.find(marker) {
                    let split = pos + marker.len();
                    return write!(
                        f,
                        "{}{}{}",
                        &self.cargo_triple[..split],
                        ver,
                        &self.cargo_triple[split..]
                    );
                }
            }
        }
        write!(f, "{}", self.cargo_triple)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_linux_glibc_and_musl_via_xtarget() {
        let spec = TargetSpec::parse("x86_64-unknown-linux-gnu.2.31");
        assert_eq!(spec.cargo_triple, "x86_64-unknown-linux-gnu");
        assert_eq!(spec.glibc_version.as_deref(), Some("2.31"));
        assert_eq!(spec.os, TargetOs::Linux);
        assert_eq!(spec.env, TargetEnv::Gnu);

        let musl = TargetSpec::parse("aarch64-unknown-linux-musl");
        assert_eq!(musl.os, TargetOs::Linux);
        assert_eq!(musl.env, TargetEnv::Musl);
    }

    #[test]
    fn parses_windows_android_ohos_and_ios_qualifiers() {
        let msvc = TargetSpec::parse("aarch64-pc-windows-msvc");
        assert_eq!(msvc.os, TargetOs::Windows);
        assert_eq!(msvc.env, TargetEnv::Msvc);

        let mingw = TargetSpec::parse("x86_64-pc-windows-gnullvm");
        assert_eq!(mingw.os, TargetOs::Windows);
        assert_eq!(mingw.env, TargetEnv::Gnu);

        let android = TargetSpec::parse("aarch64-linux-android28");
        assert_eq!(android.cargo_triple, "aarch64-linux-android");
        assert_eq!(android.os, TargetOs::Android);
        assert_eq!(android.android_api, Some(28));

        let ohos = TargetSpec::parse("aarch64-unknown-linux-ohos");
        assert_eq!(ohos.os, TargetOs::Ohos);

        let ios = TargetSpec::parse("aarch64-apple-ios16.0");
        assert_eq!(ios.cargo_triple, "aarch64-apple-ios");
        assert_eq!(ios.os, TargetOs::Ios);
        assert_eq!(ios.min_os_version.as_deref(), Some("16.0"));
    }
}
