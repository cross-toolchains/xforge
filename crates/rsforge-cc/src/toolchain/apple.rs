//! macOS and iOS SDK discovery via `xcrun`, `--apple-sdk`, or `xmac`.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use super::{ToolchainEnv, ToolchainOptions, cache_root, find_in_path_or_tools, run_stdout};
use crate::target::TargetSpec;

pub(super) fn prepare_macos(target: &TargetSpec, opts: &ToolchainOptions) -> Result<ToolchainEnv, String> {
    let sdk = resolve_apple_sdk("macosx", opts)?;
    let mut vars = BTreeMap::new();
    vars.insert("SDKROOT".to_string(), sdk.clone());
    Ok(ToolchainEnv {
        vars,
        summary: format!("Apple macOS SDK ({sdk}) for {target}"),
    })
}

pub(super) fn prepare_ios(target: &TargetSpec, opts: &ToolchainOptions) -> Result<ToolchainEnv, String> {
    let sdk_name = if target.is_ios_simulator() {
        "iphonesimulator"
    } else {
        "iphoneos"
    };
    let sdk = resolve_apple_sdk(sdk_name, opts)?;
    let mut vars = BTreeMap::new();
    vars.insert("SDKROOT".to_string(), sdk.clone());
    vars.insert("IPHONEOS_DEPLOYMENT_TARGET".to_string(), "13.0".to_string());
    Ok(ToolchainEnv {
        vars,
        summary: format!("Apple {sdk_name} SDK ({sdk}) for {target}"),
    })
}

fn resolve_apple_sdk(sdk_name: &str, opts: &ToolchainOptions) -> Result<String, String> {
    if let Some(path) = &opts.apple_sdk {
        if !path.is_dir() {
            return Err(format!("specified --apple-sdk does not exist: {}", path.display()));
        }
        return Ok(path.display().to_string());
    }
    if let Ok(val) = env::var("RSFORGE_APPLE_SDK") {
        let p = PathBuf::from(&val);
        if p.is_dir() {
            return Ok(val);
        }
    }
    if cfg!(target_os = "macos") {
        return run_stdout("xcrun", &["--sdk", sdk_name, "--show-sdk-path"]);
    }

    let cached_sdk = cache_root()
        .join("sysroots")
        .join(sdk_name)
        .join("MacOSX.sdk");
    if cached_sdk.is_dir() {
        return Ok(cached_sdk.display().to_string());
    }

    let accepted = opts.accept_apple_license
        || matches!(
            env::var("RSFORGE_ACCEPT_APPLE_LICENSE").as_deref(),
            Ok("1") | Ok("true") | Ok("yes")
        );
    if sdk_name == "macosx" && accepted {
        if let Some(xmac) = find_in_path_or_tools("xmac") {
            let out_dir = cache_root().join("sysroots").join(sdk_name);
            fs::create_dir_all(&out_dir)
                .map_err(|e| format!("failed to create {}: {e}", out_dir.display()))?;
            eprintln!(
                "[rsforge] fetching macOS SDK into {} via xmac...",
                out_dir.display()
            );
            let status = Command::new(&xmac)
                .args(["splat", "--accept-license", "--output"])
                .arg(&out_dir)
                .status()
                .map_err(|e| format!("failed to run xmac: {e}"))?;
            if status.success() && cached_sdk.is_dir() {
                return Ok(cached_sdk.display().to_string());
            }
            return Err("xmac failed to fetch MacOSX.sdk".to_string());
        }
        return Err(
            "xmac not found in PATH or ~/.cache/rsforge/tools/bin; install xmac or pass --apple-sdk <PATH>"
                .to_string(),
        );
    }

    Err(format!(
        "building for `{sdk_name}` on non-macOS host requires --apple-sdk <PATH>, RSFORGE_APPLE_SDK, or --accept-apple-license (for macosx via xmac)"
    ))
}
