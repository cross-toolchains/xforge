# xforge-cli

Command-line dispatcher and multicall compiler proxy for [`xforge`](../../README.md).

- Feature-gated subcommands: `build` (`rust`), `cmake` / `c-lib` (`cpp`), `go` (`go`), plus always-on `run` and `env`.
- Transparently switches into multicall proxy mode when invoked as `xforge-clang` / `xforge-clang-cl`.

## ⚖️ License

Dual-licensed under either of [Apache-2.0](../../LICENSE-APACHE) or [MIT](../../LICENSE-MIT) at your option.
