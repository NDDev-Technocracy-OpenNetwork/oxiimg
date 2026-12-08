# ADR-0001: Isolate libavif and libaom FFI in a dedicated crate

## Status

Accepted

## Context

`oxiimg` enforces `unsafe_code = "forbid"` at the workspace level so the optimization pipeline, content classifier, perceptual search, WebP metadata muxer, PDF rendering integration, and CLI remain 100% safe Rust.

High-efficiency AVIF encoding requires fine-grained controls exposed by `libavif` 1.4.2 and `libaom` 3.15.3 that high-level Rust wrappers omit:

- `avifEncoderSetCodecSpecificOption` for `tune=iq`, `tune=ssimulacra2`, `sharpness`, and quantization matrix flags (`enable-qm`).
- Explicit AV1 tile grids (`tileRowsLog2`, `tileColsLog2`, `autoTiling`), notably `2x2` tiling for fast multi-core decoding.
- Native 8-bit and 10-bit `YUV400` monochrome, `YUV420`, `YUV422`, and `YUV444` encoding alongside alpha quality control.
- Exact ICC profile, EXIF, XMP, and CICP color metadata round-tripping.

Vendoring C sources directly inside the `oxiimg` crate would duplicate upstream maintenance and push the published archive toward the 10 MiB crates.io package limit.

## Decision

1. Isolate all `unsafe` AVIF FFI code inside a single minimal workspace crate: `crates/oxiimg-avif-ffi`.
2. Wrap the existing `libavif-sys` (`default-features = false`, `features = ["codec-aom"]`) and `libaom-sys` crates rather than vendoring C sources directly.
3. Keep `unsafe_code = "forbid"` across the workspace root and `crates/oxiimg`. Override only `unsafe_code = "allow"` in `crates/oxiimg-avif-ffi/Cargo.toml` while keeping `clippy::all = "deny"` and `unreachable_pub = "warn"`.
4. Require RAII drop guards for every native allocation (`avifImage`, `avifEncoder`, `avifDecoder`, `avifRWData`), explicit dimension and pixel-count caps on decode, NUL-byte validation on codec options, a `// SAFETY:` comment above every `unsafe` block, and dedicated unit tests covering every reachable `unsafe` block and error path. Native C allocator out-of-memory returns (`avif*Create` returning `NULL`) are checked and converted to `AvifFfiError::AllocationFailed`, though deterministic OOM injection is not feasible without replacing the global C allocator.
5. Guard native FFI execution under `#[cfg(docsrs)]` and configure `[package.metadata.docs.rs]` so docs.rs builds offline without compiling C toolchains.

## Consequences

- `crates/oxiimg` stays 100% `#![forbid(unsafe_code)]` while gaining full access to `libaom` still-image tuning and `2x2` tiling.
- Both `oxiimg-avif-ffi` and `oxiimg` stay tiny as `.crate` tarballs (well under 10 MiB).
- Native AVIF codecs sit behind a clean Rust trait in `crates/oxiimg`, allowing optional pure-Rust backends to be added in future releases without breaking the public API.

## Verification

- Workspace Cargo lints reject any `unsafe` block outside `crates/oxiimg-avif-ffi`.
- `crates/oxiimg-avif-ffi` unit tests exercise every reachable `unsafe` block across valid encodes, padded-stride views, decodes, 8-bit and 10-bit modes, `YUV400`/`YUV420`/`YUV422`/`YUV444`, alpha, `2x2` and automatic tiling, `tune=iq`/`ssimulacra2`/`ssim`/`psnr`, limited and full CICP ranges, ICC/EXIF/XMP metadata round-trips, deterministic `DecodeLimits` enforcement, and early post-allocation error exits.
- `DOCS_RS=1 RUSTDOCFLAGS="--cfg docsrs" cargo doc --workspace --locked --no-deps --all-features` succeeds cleanly.
