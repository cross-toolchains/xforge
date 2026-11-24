# rsforge

A programmable build system and cross-compilation toolchain orchestrator for Rust, inspired by `zig build`.

`rsforge` has zero external Rust crate dependencies (`std`-only) and eliminates manual setup of C/C++ cross-compilers, platform sysroots, and Docker containers.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./docs/architecture-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="./docs/architecture-light.svg">
  <img alt="rsforge architecture" src="./docs/architecture-light.svg">
</picture>

## Usage

Build one or more targets from a single host:

```bash
rsforge build -t aarch64-apple-darwin
rsforge build -t x86_64-unknown-linux-gnu -t x86_64-pc-windows-gnu
rsforge build -t x86_64-pc-windows-msvc --accept-ms-license
rsforge build -t aarch64-apple-ios -t aarch64-linux-android --release
```

Pass extra arguments through to Cargo after `--`:

```bash
rsforge build -C /path/to/project -t x86_64-unknown-linux-gnu -- --all-features
```

## Programmable Builds (`forge.rs`)

If a project contains a `forge.rs` file at its root, `rsforge` compiles and caches it as a two-phase (`Configure` -> `Make`) build runner under `target/rsforge-cache/runner/`:

```rust
pub fn build(b: &mut Build) {
    let (meta, _path) = b.add_write_file("build-meta", "build_info.txt", "built_by=rsforge\n");
    let cargo = b.add_cargo_build("build-app", vec!["x86_64-unknown-linux-gnu".into()]);
    b.depend_on(cargo, meta);
}
```

Use `--no-script` to bypass `forge.rs` and invoke the default Cargo step directly.

## Targets & Toolchains

| Target Family | Toolchain Backend | Override Flag / Env |
| :--- | :--- | :--- |
| `*-apple-darwin`, `*-apple-ios` | Xcode SDK (`xcrun` on macOS) | `--apple-sdk` / `RSFORGE_APPLE_SDK` |
| `*-linux-android` | Android NDK LLVM | `--android-ndk` / `ANDROID_NDK_HOME` |
| `*-pc-windows-msvc` | `clang-cl` + `lld-link` + `llvm-lib` + `xwin` CRT/SDK | `--msvc-sdk` / `RSFORGE_MSVC_SDK` |
| `*-pc-windows-gnu` | `llvm-mingw` (`clang` + `lld` + UCRT) | — |
| `*-unknown-linux-gnu` | Linux GNU cross-toolchain or LLVM `clang` + sysroot | `--sysroot` / `RSFORGE_SYSROOT` |

Toolchains and SDKs are lazily cached under `~/.cache/rsforge` (override via `RSFORGE_CACHE_DIR`).

## Status

Early MVP. Currently implements `forge.rs` two-phase DAG orchestration, a pure-`std` SHA-256 content-addressed cache (CAS) with `.d` depfile tracking, cross-host multicall toolchain proxies, and multi-target Cargo builds. Parallel DAG scheduling, `--watch` incremental rebuilds, and first-class `CCompileStep` are next.

## License

Licensed under either of [Apache-2.0](LICENSE-APACHE) or [MIT](LICENSE-MIT) at your option.
