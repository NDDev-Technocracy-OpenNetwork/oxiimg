# oxiimg

Perceptual AVIF and WebP optimizer for images and PDF pages, built by [NDDev](https://nddev.ai).

`oxiimg` automatically classifies images into near-bilevel scans, continuous-tone grayscale, and
color imagery, then targets a perceptual SSIMULACRA2 quality floor with bounded interpolated search.
Near-bilevel documents route to `1/2/3-bit` palette lossless WebP (`VP8L`), while continuous-tone
grayscale and color images route to `2x2` tiled AVIF (`libaom` with `tune=iq`).

## Features

- **Adaptive content routing (`EncodeMode::Auto`):** Single-pass classifier separating near-bilevel
  scans and line art from continuous-tone grayscale and color imagery.
- **Perceptual SSIMULACRA2 rate control:** Bounded interpolated quality search targeting a minimum
  SSIMULACRA2 score (`60.0..=99.0`) in up to 6 probes (default 4), backed by pure-Rust SIMD
  `fast-ssim2` with precomputed reference reuse across every probe and dual-format lane.
- **High-control AVIF (`libavif` + `libaom`):** Explicit `2x2` tiling for parallel tile decoding,
  `tune=iq` and `tune=ssimulacra2`, 8-bit and 10-bit `YUV400`/`YUV420`/`YUV422`/`YUV444`, alpha
  quality control, and ICC/EXIF/XMP/CICP metadata.
- **Adaptive and lossy WebP:** `1/2/3-bit` adaptive-endpoint lossless palette WebP for monochrome
  scans, explicit lossy `sharp_yuv` WebP that never palette-quantizes subtle 8-bit residuals, and
  pure-safe `RIFF`/`VP8X` `ICCP`/`EXIF`/`XMP` metadata muxing.
- **Zero-copy pixel views and dual output:** Dependency-free `ImageView`, `Rgb8View`, `Rgba8View`,
  and `Gray8View` seam, concurrent `encode_dual` (AVIF + WebP from one lossless decode), and fast
  `<= 480px` WebP preview generation.
- **Optional pure-Rust PDF pipeline (`pdf` feature):** Permissive Apache-2.0/MIT page rendering
  powered by `hayro` with explicit input-byte, page-count, per-page pixel, and total-duration
  limits. Core builds carry zero PDF dependencies.

## Quickstart

### CLI

```bash
# Inspect image dimensions and content class
oxiimg inspect scan.png --json

# Optimize automatically (palette lossless WebP for scans, 2x2 tiled AVIF for color)
oxiimg optimize photo.png -o photo.avif --format auto --target-ssim2 80.5 --preview preview.webp --json

# Emit both AVIF and WebP from one lossless decode
oxiimg dual photo.png --avif photo.avif --webp photo.webp --target-ssim2 80.5

# Render and optimize PDF pages explicitly (requires building with `--features pdf`)
oxiimg pdf document.pdf -o pages/ --dpi 150 --format auto --preview --json
```

### Rust library

Add `oxiimg` to `Cargo.toml` (disable default features to omit CLI dependencies, or enable `pdf`
for PDF page rendering):

```toml
[dependencies]
oxiimg = { version = "0.1", default-features = false }
```

```rust,no_run
use oxiimg::{EncodeMode, OptimizeOptions, optimize_bytes};

fn main() -> Result<(), oxiimg::OxiimgError> {
    let input = std::fs::read("input.png")?;
    let opts = OptimizeOptions {
        mode: EncodeMode::Auto,
        target_ssimulacra2: Some(80.5),
        ..Default::default()
    };
    let result = optimize_bytes(&input, &opts)?;
    std::fs::write(format!("output.{}", result.format.extension()), &result.bytes)?;
    Ok(())
}
```

### Optional PDF feature

```toml
[dependencies]
oxiimg = { version = "0.1", default-features = false, features = ["pdf"] }
```

```rust,no_run
#[cfg(feature = "pdf")]
fn render_all(pdf_bytes: &[u8]) -> Result<(), oxiimg::OxiimgError> {
    let opts = oxiimg::PdfRenderOptions {
        dpi: Some(150.0),
        max_pages: 200,
        max_pixels_per_page: 32_000_000,
        ..Default::default()
    };
    let pages = oxiimg::optimize_pdf(pdf_bytes, &opts)?;
    println!("optimized {} pages", pages.len());
    Ok(())
}
```

## Benchmarks

Every number below comes from the deterministic, zero-external-file benchmark binary included in
this repository. Byte sizes, probe counts, and SSIMULACRA2 scores are reproducible across runs;
wall-clock timings vary with CPU frequency and host scheduling.

### Reproduce locally

```bash
# Full-resolution Markdown tables
cargo run --release --example bench_suite

# Machine-readable JSON output (add `--quick` for a 0.25x smoke run)
cargo run --release --example bench_suite -- --json
```

Measured on `Linux x86_64`, `13th Gen Intel(R) Core(TM) i9-13900K` (`22` logical CPUs), Rust
`1.100.1`, `--release`, `target_ssimulacra2 = 80.5` (decode times report median of 5 warm decodes):

### Near-bilevel scanned text (`scanned_text_1600x2200`, `Gray8`, PNG baseline `1,824,287` bytes)

| Mode | Output | Bytes | Savings vs PNG | Encode ms | Decode ms | Probes | SSIMULACRA2 |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `oxiimg` Auto (`Balanced`) | `webp-ll (2-bit)` | 65,276 | +96.4% | 715.4 | 4.0 | 2 | 83.90 |
| `oxiimg` AVIF 2x2 (`Balanced`, s6, `tune=iq`) | `avif 2x2 (q=66)` | 338,691 | +81.4% | 2994.5 | 116.9 | 4 | 81.31 |
| AVIF 1x1 baseline (single-tile, s6, `tune=iq`) | `avif 1x1 (q=66)` | 337,772 | +81.5% | 700.5 | 153.3 | 1 | 81.20 |
| WebP lossy (`sharp_yuv`, m4) | `webp (q=68)` | 405,638 | +77.8% | 1723.0 | 21.3 | 3 | 80.69 |
| PNG lossless | `png` | 1,824,287 | +0.0% | 6.0 | 5.1 | 1 | 100.00 |

### Continuous-tone grayscale (`grayscale_photo_1600x1200`, `Gray8`, PNG baseline `564,082` bytes)

| Mode | Output | Bytes | Savings vs PNG | Encode ms | Decode ms | Probes | SSIMULACRA2 |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `oxiimg` Auto (`Balanced`) | `avif 2x2 (q=54)` | 21,904 | +96.1% | 788.6 | 7.3 | 4 | 82.33 |
| `oxiimg` AVIF 2x2 (`Balanced`, s6, `tune=iq`) | `avif 2x2 (q=54)` | 21,904 | +96.1% | 861.8 | 11.6 | 4 | 82.33 |
| AVIF 1x1 baseline (single-tile, s6, `tune=iq`) | `avif 1x1 (q=55)` | 21,267 | +96.2% | 1550.0 | 22.1 | 4 | 83.12 |
| WebP lossy (`sharp_yuv`, m4) | `webp (q=98)` | 143,286 | +74.6% | 1422.6 | 13.2 | 4 | 90.46 |
| PNG lossless | `png` | 564,082 | +0.0% | 3.5 | 4.2 | 1 | 100.00 |

### Continuous-tone color (`color_photo_1600x1200`, `Rgb8`, PNG baseline `3,517,173` bytes)

| Mode | Output | Bytes | Savings vs PNG | Encode ms | Decode ms | Probes | SSIMULACRA2 |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `oxiimg` Auto (`Balanced`) | `avif 2x2 (q=66)` | 49,059 | +98.6% | 460.6 | 67.0 | 1 | 80.92 |
| `oxiimg` AVIF 2x2 (`Balanced`, s6, `tune=iq`) | `avif 2x2 (q=66)` | 49,059 | +98.6% | 504.3 | 127.7 | 1 | 80.92 |
| AVIF 1x1 baseline (single-tile, s6, `tune=iq`) | `avif 1x1 (q=66)` | 48,462 | +98.6% | 761.1 | 110.1 | 1 | 80.90 |
| WebP lossy (`sharp_yuv`, m4) | `webp (q=98)` | 528,334 | +85.0% | 2174.6 | 23.8 | 4 | 87.45 |
| PNG lossless | `png` | 3,517,173 | +0.0% | 13.8 | 11.2 | 1 | 100.00 |

### `SpeedPreset::FastWire` (`color_wire_1600x2200`, decoded `Rgb8`, PNG baseline `6,445,901` bytes)

| Mode | Output | Bytes | Savings vs PNG | Encode ms | Decode ms | Probes | SSIMULACRA2 |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| FastWire AVIF 2x2 (`s8`, target 80.5) | `avif 2x2 (q=70)` | 121,511 | +98.1% | 1911.3 | 159.2 | 3 | 80.88 |
| FastWire WebP (`sharp_yuv` `m2`, target 80.5) | `webp (q=98)` | 938,602 | +85.4% | 2269.6 | 45.7 | 4 | 86.22 |
| FastWire AVIF 2x2 (`s8`, fixed `q=65`) | `avif 2x2 (q=65)` | 82,067 | +98.7% | 109.4 | 172.9 | 1 | 79.10 |
| FastWire WebP (`sharp_yuv` `m2`, fixed `q=78`) | `webp (q=78)` | 112,940 | +98.2% | 206.4 | 12.6 | 1 | 71.68 |

### Scorer microbenchmark (`color_photo_1600x1200` `Rgb8`, 4-probe search simulation)

| Scorer | Total ms (4 probes) | Avg ms/probe | Speedup vs oracle | Max delta vs oracle |
| --- | ---: | ---: | ---: | ---: |
| `ssimulacra2 0.5.1` (oracle, 4x full) | 6308.0 | 1577.0 | 1.00x | 0.000000 |
| `fast-ssim2 0.9.1` (single-shot, 4x full) | 1520.1 | 380.0 | 4.15x | 0.115370 |
| `fast-ssim2 0.9.1` (prepared ref, 1 prep + 4 compare) | 1046.9 | 261.7 | 6.03x | 0.115370 |

Prepared-reference reuse cuts `fast-ssim2` 4-probe scoring time by 31% relative to single-shot
evaluation (`6.03x` faster than `ssimulacra2 0.5.1`) with `0.000000` score difference between
prepared-reference and single-shot calls.

## Architecture and crate comparison

| Capability | `oxiimg` | `ravif` | `libavif` / `libavif-sys` | `image-webp` | `webp` (`libwebp`) |
| --- | --- | --- | --- | --- | --- |
| Output formats | AVIF + WebP (lossy and palette lossless) | AVIF encode only (`rav1e`) | AVIF (`libavif` C bindings) | WebP (lossless and basic lossy) | WebP (lossy and lossless) |
| Decoders included | AVIF, WebP, PNG, JPEG, GIF, BMP, TIFF | None (encoder only) | AVIF decode (`libavif` minimal / unsafe FFI) | WebP decode | WebP decode |
| Adaptive content routing | Yes (near-bilevel -> palette WebP-LL, photo -> 2x2 AVIF) | No | No | No | No |
| Perceptual SSIMULACRA2 rate control | Yes (interpolated search, SIMD `fast-ssim2` reference reuse) | No (manual quality) | No (manual quantizer) | No | No (manual quality) |
| AVIF `libaom` `tune=iq` and explicit `2x2` tiling | Yes (isolated in `oxiimg-avif-ffi`) | No (`rav1e`) | Manual via unsafe C structs | N/A | N/A |
| WebP `sharp_yuv` and container metadata | `libwebp` `sharp_yuv` + pure-safe `RIFF`/`VP8X` ICC/EXIF/XMP muxer | N/A | N/A | ICC/EXIF/XMP chunks; basic encoder without `sharp_yuv` | `sharp_yuv` via `WebPConfig`; no container muxer |
| Zero-copy views and concurrent dual output | Yes (`ImageView` + `encode_dual`) | Borrowed `Img` slices | Raw C pointers | Slice-based encode | Tightly packed slices |
| Optional pure-Rust PDF pipeline (`pdf` feature) | Yes (`hayro`, Apache-2.0/MIT) | No | No | No | No |
| Safety boundary | Core `#![forbid(unsafe_code)]`; FFI isolated in `oxiimg-avif-ffi` | Pure Rust (`rav1e`) | Unsafe C FFI (`libavif-sys`) | Pure Rust (`#![forbid(unsafe_code)]`) | Unsafe C FFI (`libwebp-sys`) |

## Safety boundary and platforms

`crates/oxiimg` compiles with `#![forbid(unsafe_code)]`. All native `libavif` and `libaom` calls
live in the minimal isolated crate `crates/oxiimg-avif-ffi` behind RAII drop guards, explicit
bounds checks, and dedicated unit tests. See [ADR-0001](docs/decisions/0001-isolated-avif-ffi.md).

Tested on Linux (`x86_64`, `aarch64`), macOS (`aarch64`), and Windows (`x86_64`). Building
`libaom` on `x86_64` requires `cmake` and `nasm`.

### Windows MSVC linker note

Upstream `libaom-sys 0.18.1` compiles with `/MT` (`LIBCMT`) on Windows MSVC and `libavif-sys 0.18.0`
defaults to `/MDd` (`MSVCRTD`) in debug profiles, while Rust links `/MD` (`MSVCRT`). All native
allocations are freed strictly by their owning library (`libaom`, `libavif`, `libwebp`, or Rust),
so no allocation crosses CRT heaps, but MSVC emits `LNK4098` under `-D warnings` or
`CARGO_BUILD_WARNINGS=deny`. Downstream Windows MSVC projects that deny warnings can add to
`.cargo/config.toml`:

```toml
[target.'cfg(target_env = "msvc")']
rustflags = [
  "-C", "link-arg=/NODEFAULTLIB:LIBCMT",
  "-C", "link-arg=/NODEFAULTLIB:MSVCRTD",
]
```

## Development checks

```bash
just setup
just check
just test
just verify
```

## License and attribution

Licensed under the Apache License, Version 2.0 ([LICENSE](LICENSE)). See [NOTICE](NOTICE) for
copyright and third-party codec and metric notices.

Built by [NDDev](https://nddev.ai). When distributing or referencing this project, please credit
NDDev and link to [https://github.com/NDDev-Technocracy-OpenNetwork/oxiimg](https://github.com/NDDev-Technocracy-OpenNetwork/oxiimg).
