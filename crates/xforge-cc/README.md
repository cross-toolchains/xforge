# xforge-cc

Cross-platform toolchain orchestration and CAS-cached C/C++ compilation library for [`xforge`](../../README.md).

- Parses target triples and qualifiers via [`xtarget`](https://github.com/cross-toolchains/xtarget).
- Resolves portable compilers (`xllvm` / `xgcc`) via [`xcompiler`](https://github.com/cross-toolchains/xcompiler) with 4-mode fallback control.
- Prepares target sysroots via [`xsysroot`](https://github.com/cross-toolchains/xsysroot) (`xlinux`, `xmac`, `xios`, `xdroid`, `xohos`, `xwindows`).
- Generates CMake toolchain files (`toolchain.cmake`) and Meson cross-files (`cross.ini`).
- Compiles parallel CAS-cached C/C++ static libraries with `.d` depfile tracking and `compile_commands.json` export.

## ⚖️ License

Dual-licensed under either of [Apache-2.0](../../LICENSE-APACHE) or [MIT](../../LICENSE-MIT) at your option.
