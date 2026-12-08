# oxiimg

Rust workspace implementing a perceptual AVIF and WebP optimizer for images and PDF pages.

## Layout

- `crates/oxiimg`: Core library and CLI binary (`#![forbid(unsafe_code)]`).
- `crates/oxiimg-avif-ffi`: Isolated `libavif-sys` + `libaom-sys` FFI wrapper (sole crate allowed to use `unsafe`, governed by `docs/decisions/0001-isolated-avif-ffi.md`).
- `docs/decisions/`: Accepted architecture decision records.
- `.github/workflows/`: Cross-platform CI, promotion, release, and security workflows.

## Commands

Run `just --list` for all commands:

- `just setup`: Fetch locked Cargo dependencies.
- `just check`: Format, license/advisory (`cargo-deny`), and unused dependency (`cargo-shear`) checks.
- `just fix`: Format the justfile and all Rust sources.
- `just test`: Run `clippy -D warnings` and `cargo-nextest` across all workspace targets and features.
- `just build`: Build workspace release artifacts with all features enabled.
- `just verify`: Run `check`, `test`, `build`, `docs.rs` rustdoc verification, and `.crate` packaging checks.

## Engineering rules

- Keep `#![forbid(unsafe_code)]` across `crates/oxiimg`. Any native AVIF FFI belongs strictly inside `crates/oxiimg-avif-ffi` with RAII guards, `// SAFETY:` comments, and dedicated unit tests for every `unsafe` block.
- Keep `crates/oxiimg` core free of PDF dependencies unless the optional `pdf` feature is enabled.
- Enforce `EncodeMode::WebpLossy` strictly as lossy WebP without palette quantization.
- Keep every dependency on permissive licenses allowed in `deny.toml` (no GPL, LGPL, AGPL, or SSPL).
