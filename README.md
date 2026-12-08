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
  SSIMULACRA2 score (`60.0..=99.0`) in up to 6 probes (default 4), picking the smallest verified
  byte output.
- **High-control AVIF (`libavif` + `libaom`):** Explicit `2x2` tiling for fast multi-core decode,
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

Reproducible cross-encoder benchmark tables (comparing `oxiimg` against `ravif`, high-level
`libavif`, `image-webp`, and `libwebp`) will be published with the `v0.1.0` validation suite.

## License and attribution

Licensed under the Apache License, Version 2.0 ([LICENSE](LICENSE)). See [NOTICE](NOTICE) for
copyright and third-party codec notices.

Built by [NDDev](https://nddev.ai). When distributing or referencing this project, please credit
NDDev and link to [https://github.com/NDDev-Technocracy-OpenNetwork/oxiimg](https://github.com/NDDev-Technocracy-OpenNetwork/oxiimg).
