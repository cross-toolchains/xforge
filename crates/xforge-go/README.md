# xforge-go

Go / CGO cross-compilation backend for [`xforge`](../../README.md).

- Maps normalized targets via `xtarget` into `GOOS` and `GOARCH` with `CGO_ENABLED=1`.
- Injects `CC`, `CXX`, `AR`, `RANLIB`, `CFLAGS`, and `SDKROOT` from `xforge-cc` and runs multi-target `go build`.

## ⚖️ License

Dual-licensed under either of [Apache-2.0](../../LICENSE-APACHE) or [MIT](../../LICENSE-MIT) at your option.
