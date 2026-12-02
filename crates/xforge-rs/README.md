# xforge-rs

Rust build backend for [`xforge`](../../README.md).

- Drives multi-target `cargo build` with isolated per-target toolchain environment variables (`CC_<triple>`, `CXX_<triple>`, `AR_<triple>`, `CARGO_TARGET_<TRIPLE>_LINKER`, `SDKROOT`).
- Compiles and caches two-phase (`Configure` -> `Make`) `forge.rs` DAG build scripts.
- Provides a pure-`std` incremental file watcher (`--watch`).

## ⚖️ License

Dual-licensed under either of [Apache-2.0](../../LICENSE-APACHE) or [MIT](../../LICENSE-MIT) at your option.
