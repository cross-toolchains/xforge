//! Standardized build artifact manifest model for downstream consumers
//! (`xsign` signing and `xbundle` packaging).

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use xtarget::Target;

/// Classification of a built output artifact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactKind {
    /// Standalone executable binary (`.exe`, `.wasm`, ELF/Mach-O executable).
    Executable,
    /// Dynamic/shared library (`.so`, `.dylib`, `.dll`).
    DynamicLib,
    /// Static archive library (`.a`, `.lib`).
    StaticLib,
    /// Detached debug symbol file or bundle (`.debug`, `.pdb`, `.dSYM`).
    DebugSymbols,
}

/// Structured build artifact record shared across `xforge-rs`, `xforge-cpp`,
/// `xforge-go`, `xsign`, and `xbundle`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildArtifact {
    pub target: Target,
    pub kind: ArtifactKind,
    pub path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub debug_symbols: Option<PathBuf>,
}

impl BuildArtifact {
    pub fn new(target: Target, kind: ArtifactKind, path: PathBuf) -> Self {
        Self {
            target,
            kind,
            path,
            debug_symbols: None,
        }
    }
}

/// Renders a pretty-printed JSON manifest array of `BuildArtifact` records.
pub fn render_artifact_manifest_json(artifacts: &[BuildArtifact]) -> Result<String, String> {
    serde_json::to_string_pretty(artifacts)
        .map_err(|e| format!("failed to serialize artifact manifest: {e}"))
}

/// Writes the JSON artifact manifest to `path`, creating parent directories as needed.
pub fn write_artifact_manifest(path: &Path, artifacts: &[BuildArtifact]) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    let json = render_artifact_manifest_json(artifacts)?;
    fs::write(path, format!("{json}\n"))
        .map_err(|e| format!("failed to write {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_and_deserializes_build_artifact_manifest() {
        let target = Target::parse("aarch64-unknown-linux-gnu.2.31").unwrap();
        let artifact = BuildArtifact {
            target,
            kind: ArtifactKind::Executable,
            path: PathBuf::from("target/aarch64-unknown-linux-gnu/release/app"),
            debug_symbols: Some(PathBuf::from(
                "target/aarch64-unknown-linux-gnu/release/app.debug",
            )),
        };

        let json = render_artifact_manifest_json(std::slice::from_ref(&artifact)).unwrap();
        assert!(json.contains("\"target\": \"aarch64-unknown-linux-gnu.2.31\""));
        assert!(json.contains("\"kind\": \"executable\""));
        assert!(json.contains("app.debug"));

        let decoded: Vec<BuildArtifact> = serde_json::from_str(&json).unwrap();
        assert_eq!(decoded, vec![artifact]);
    }
}
