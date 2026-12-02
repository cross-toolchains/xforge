# xforge-cpp

C/C++ build backend for [`xforge`](../../README.md).

- `run_cmake_build`: zero-config multi-target CMake cross-compilation via auto-generated `toolchain.cmake` files backed by `xforge-cc`.
- `build_c_library`: direct parallel CAS-cached C/C++ static library compilation with `.d` depfile invalidation and `compile_commands.json` generation.

## ⚖️ License

Dual-licensed under either of [Apache-2.0](../../LICENSE-APACHE) or [MIT](../../LICENSE-MIT) at your option.
