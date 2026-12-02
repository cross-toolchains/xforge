<div align="center">

<h1>xforge</h1>

**Zero-Docker cross-build orchestrator for Rust, C/C++ (CMake), Go (CGO), and generic toolchains.**

Pairs [`xtarget`](https://github.com/cross-toolchains/xtarget), [`xcompiler`](https://github.com/cross-toolchains/xcompiler) (`xllvm` + `xgcc`), and [`xsysroot`](https://github.com/cross-toolchains/xsysroot) (`xlinux` / `xmac` / `xios` / `xdroid` / `xohos` / `xwindows`) into one-command cross-compilation across Linux, macOS, and Windows.

</div>

---

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="./docs/architecture-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="./docs/architecture-light.svg">
  <img alt="xforge architecture" src="./docs/architecture-light.svg">
</picture>

## Crates

| Crate | Role | Highlights |
| :--- | :--- | :--- |
| `xforge` | Unified CLI + Facade | Single entry point combining all enabled language backends |
| `xforge-cc` | Toolchain Orchestrator | Resolves `xcompiler` (4-mode LLVM/GCC dispatch) + `xsysroot`, generates `toolchain.cmake` / Meson `cross.ini`, CAS-cached C/C++ builds |
| `xforge-rs` | Rust Backend | Multi-target `cargo build`, two-phase `forge.rs` DAG runner, `--watch` incremental rebuilds |
| `xforge-cpp` | C/C++ Backend | Zero-config `xforge cmake` cross-builds and CAS-cached `xforge c-lib` static archives |
| `xforge-go` | Go / CGO Backend | Automatic `GOOS`, `GOARCH`, `CGO_ENABLED=1`, `CC`/`CXX`/`SDKROOT` wiring for `go build` |
| `xforge-cache` | Content-Addressed Cache | Pure-`std` SHA-256 CAS store + `.d` depfile invalidation |
| `xforge-cli` | CLI Dispatcher | Feature-gated subcommands (`build`, `cmake`, `go`, `run`, `env`, `c-lib`) and multicall proxy |

## 📦 Install

### From binary

```sh
cargo binstall xforge
```

### From tarball

Download a prebuilt archive from [Releases](https://github.com/cross-toolchains/xforge/releases), or extract directly:

```sh
curl -fsSL https://github.com/cross-toolchains/xforge/releases/latest/download/xforge-x86_64-unknown-linux-musl.tar.gz | tar -xz
```

### From source

```sh
cargo install --git https://github.com/cross-toolchains/xforge xforge
```

## 🚀 Usage

### Rust (`xforge build`)

```sh
# Cross-compile Rust targets with pinned glibc, Windows MinGW/MSVC, macOS, iOS, Android, or OpenHarmony
xforge build -t x86_64-unknown-linux-gnu.2.31 -t x86_64-pc-windows-gnullvm --release
xforge build -t x86_64-pc-windows-msvc --accept-ms-license --release
xforge build -t aarch64-apple-darwin --accept-apple-license --release
xforge build -t aarch64-linux-android24 --accept-android-license --release

# Pass extra arguments through to Cargo after `--`
xforge build -C /path/to/project -t aarch64-unknown-linux-musl -- --all-features
```

### C/C++ CMake (`xforge cmake`)

```sh
# Zero-config CMake cross-compilation (auto-generates toolchain.cmake)
xforge cmake -G Ninja --release \
  -t x86_64-unknown-linux-gnu.2.31 \
  -t aarch64-unknown-linux-musl \
  -t x86_64-pc-windows-gnullvm

# Select GCC backend (or enable fallback to LLVM when GCC is unavailable on the host)
xforge cmake -G Ninja --backend gcc -t x86_64-pc-windows-gnu
xforge cmake -G Ninja --backend gcc --fallback -t x86_64-unknown-linux-gnu
```

### Go + CGO (`xforge go`)

```sh
xforge go -t x86_64-unknown-linux-gnu.2.31 -t x86_64-pc-windows-gnullvm -o ./out/app
```

### Generic Commands & Build Systems (`xforge run` / `xforge env`)

```sh
# Run Make, Autotools, Meson, maturin, napi-rs, or any custom command with injected target env
xforge run -t aarch64-unknown-linux-musl -- make -j

# Export shell / GitHub Actions env, CMake toolchain, or Meson cross-file
eval "$(xforge env -t aarch64-unknown-linux-musl)"
xforge env -t aarch64-unknown-linux-gnu.2.31 \
  --cmake-toolchain build/toolchain.cmake \
  --meson-cross-file build/cross.ini
```

### Programmable Builds (`forge.rs`)

If a project contains a `forge.rs` file at its root, `xforge build` compiles and caches it as a two-phase (`Configure` -> `Make`) build runner under `target/xforge-cache/runner/`:

```rust
pub fn build(b: &mut Build) {
    let (meta, _path) = b.add_write_file("build-meta", "build_info.txt", "built_by=xforge\n");
    let cargo = b.add_cargo_build("build-app", vec!["x86_64-unknown-linux-gnu.2.31".into()]);
    b.depend_on(cargo, meta);
}
```

Use `--no-script` to bypass `forge.rs` and invoke Cargo directly.

## Targets & Toolchains

| Target Family | Compiler (`xcompiler`) | Sysroot (`xsysroot`) | License / Override |
| :--- | :--- | :--- | :--- |
| `*-unknown-linux-gnu[.VER]` / `-musl` | `xllvm` *(default)* or `xgcc` | `xlinux` | `--sysroot` |
| `*-apple-darwin` | `xllvm` | `xmac` | `--accept-apple-license` / `--apple-sdk` |
| `*-apple-ios*` | `xllvm` | `xios` | `--apple-sdk` (or local Xcode) |
| `*-linux-android*` | `xllvm` | `xdroid` | `--accept-android-license` / `--android-ndk` |
| `*-unknown-linux-ohos` | `xllvm` | `xohos` | `--ohos-sdk` |
| `*-pc-windows-msvc` | `xllvm` (`clang-cl` + `lld-link`) | `xwindows` | `--accept-ms-license` / `--msvc-sdk` |
| `*-pc-windows-gnullvm` / `-gnu` | `xllvm` or `xgcc` | `xwindows` (MinGW/UCRT) | — |
| `wasm32-*`, bare-metal `*-none-*` | `xllvm` or `xgcc` | — | `--backend` / `--fallback` |

See [`xcompiler/docs/target-matrix.md`](https://github.com/cross-toolchains/xcompiler/blob/main/docs/target-matrix.md) for the full Target × Host support matrix and 4-mode fallback policy.

## 🦀 Library

```toml
[dependencies]
xforge-cc = { git = "https://github.com/cross-toolchains/xforge" }
```

```rust
use xforge_cc::{TargetSpec, ToolchainOptions, prepare_toolchain};

let target = TargetSpec::parse("x86_64-unknown-linux-gnu.2.31");
let tc = prepare_toolchain(&target, &ToolchainOptions::default())?;
println!("ready: {}", tc.summary);
```

## License

Dual-licensed under `MIT OR Apache-2.0`.
